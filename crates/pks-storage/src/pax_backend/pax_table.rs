//! PAX 表管理模块
//!
//! PaxTable 是一张表的 PAX 存储，包含多个 PaxBlock 和写缓冲区

use super::sharded_key_index::ShardedKeyIndex;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::error::{PksError, PksResult};
use crate::aeris_filter::AerisFilter;
use crate::columnar_store::{ColumnValue, BLOCK_SIZE};
use crate::pax_double_buffer::DirtyBitmap;
use crate::pax_incremental::BlockDirtyMap;
use pks_common::value::{CompactValue, Row};
use crate::tiered_store::{BlockPersistence, TieredStore};
use rustc_hash::FxHashMap;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

// ========================================================================
// PaxTable — 一张表的 PAX 存储
// ========================================================================

/// PAX 表：包含多个列式块和写缓冲区
pub struct PaxTable {
    /// 表名（冷层 BlockPersistence 按 table 维度隔离存储）
    pub table_name: String,
    /// 表 schema
    pub field_names: Vec<String>,
    /// field_names 的 Arc 缓存，所有 Row 物化复用，避免每次 clone Vec<String>
    pub field_names_arc: Arc<Vec<String>>,
    /// 字段类型（schema 驱动写入快速路径，零推断一遍扫描）
    pub field_types: Vec<FieldType>,
    /// field_name → field_index 映射
    pub field_index: FxHashMap<String, usize>,
    /// 已旋转的列式块
    pub blocks: Vec<super::pax_blocks::PaxBlock>,
    /// 写缓冲区（按 schema 字段顺序排列的 Vec<Value>，零 hash lookup）
    pub buffer: Vec<(i64, Vec<Value>)>,
    /// Binary write buffer (CompactValue 直通，零 ColumnValue 中转)
    pub buffer_compact: Vec<(i64, Vec<CompactValue>)>,
    /// key → (block_idx, row_offset) 索引（P9: 分片哈希，并行写入）
    pub key_index: ShardedKeyIndex,
    /// 总行数（含已删除）
    pub total_rows: usize,
    /// Aeris Filter — 自适应范围过滤器
    pub aeris: AerisFilter,
    /// 列级脏标记（增量 checkpoint 依据）
    pub dirty: DirtyBitmap,
    /// 块级脏标记（增量 checkpoint 只刷脏块）
    pub block_dirty: BlockDirtyMap,
    /// 三层内存管理器
    pub tiered: TieredStore,
    /// 冷分层持久化后端（Phase 3 TieredStore-SharedWal 集成）
    pub persistence: Option<Arc<dyn BlockPersistence + Send + Sync>>,
    /// 聚类键列名（plan33 W1）：旋转时按此列排序使块 zone map 收缩。
    /// None = 不聚类（默认）。v1 唯一设键通道 = `recluster_table`；
    /// **v5 起盘上不再持久化（v1.13 裁决：TLV 尾段终结，cluster_by 迁
    /// EntityDef 表级承载，load 时从 entity 恢复）**——本字段保留为内存态。
    pub cluster_by: Option<String>,
    /// 写代际 seq（plan46 §4.1：v5 头原子性 seq，与 idx v3 配对校验）。
    /// 每次 flush 成功 bump；v4 文件加载后从 0 起（首个 v5 flush = 1）。
    pub seq: u64,
}

impl PaxTable {
    /// 创建新的 PAX 表
    pub fn new(entity: &EntityDef) -> Self {
        let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
        let field_names_arc = Arc::new(field_names.clone());
        let field_types: Vec<FieldType> =
            entity.fields.iter().map(|f| f.field_type.clone()).collect();
        let field_index: FxHashMap<String, usize> = field_names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), i))
            .collect();
        PaxTable {
            table_name: entity.table_name.clone(),
            field_names,
            field_names_arc,
            field_types,
            field_index,
            blocks: Vec::new(),
            buffer: Vec::with_capacity(BLOCK_SIZE),
            buffer_compact: Vec::with_capacity(BLOCK_SIZE),
            key_index: ShardedKeyIndex::new(),
            total_rows: 0,
            aeris: AerisFilter::new(),
            dirty: DirtyBitmap::new(entity.fields.len()),
            block_dirty: BlockDirtyMap::new(),
            tiered: TieredStore::with_default(),
            persistence: None,
            cluster_by: None,
            seq: 0,
        }
    }

    /// 注入冷分层持久化后端
    pub fn with_persistence(
        mut self,
        persistence: Arc<dyn BlockPersistence + Send + Sync>,
    ) -> Self {
        self.persistence = Some(persistence);
        self
    }

    /// 写入一行到缓冲区，满则旋转。
    /// HashMap 在入口处一次性转成 Vec<Value>（按 schema 字段顺序），
    /// 后续 flush_buffer/build_block 全用 index 访问，零 hash。
    pub fn insert_row(&mut self, key: i64, mut values: HashMap<String, Value>) {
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

    /// Binary path: CompactValue 直通 buffer（零转换）
    pub fn insert_compact_row(&mut self, key: i64, values: &[CompactValue]) {
        self.buffer_compact.push((key, values.to_vec()));
        self.dirty.mark_all_dirty();

        if self.buffer_compact.len() >= BLOCK_SIZE {
            self.flush_buffer_compact();
        }
    }

    /// 点查
    /// 审计 AUDIT-2026-08-10-BATCH5-2.1：buffer_compact/buffer 查询顺序
    /// 状态：❌ 审计误报
    /// 原因：方法注释（121-123 行）已明确 buffer_compact > buffer > blocks 顺序。
    ///       DSQP 二进制路径是主路径，写入晚于 JSON 路径，先查 buffer_compact 保证返回最新值。
    ///       若 JSON 路径后写，update_row 会先 flush_buffer_compact 再 flush_buffer，
    ///       保证 key_index 指向最新块。
    /// 修复方向：无需修复。
    pub fn get(&self, key: i64) -> Option<Row> {
        // 查询顺序反映数据新鲜度：buffer_compact（二进制路径）> buffer（JSON 路径）> blocks（已旋转列存）。
        // 二进制路径是 DSQP 协议主路径，写入晚于 JSON 路径，必须先查以保证返回最新值。
        // 逆序遍历（.rev()）取同 key 的最新写入，符合"后写覆盖先写"语义。
        for (k, cvs) in self.buffer_compact.iter().rev() {
            if *k == key {
                return Some(super::utils::compact_slice_to_row(
                    key,
                    cvs,
                    &self.field_names_arc,
                ));
            }
        }

        // JSON 缓冲区：Vec<Value> 按 schema 字段顺序，零 hash 直接 index。
        for (k, values) in self.buffer.iter().rev() {
            if *k == key {
                let mut row_values: smallvec::SmallVec<[_; 8]> = values
                    .iter()
                    .map(|v| CompactValue::from_json_value(v.clone()))
                    .collect();
                // F64 列字符串归一（含 ±inf，2026-09-13；与 scan_all 同规则）：
                // 'INF' 字符串在 JSON buffer 无法数值化（serde_json 限制），
                // 读回时按列类型直转 F64。
                let f64_cols = self.f64_col_indexes();
                let mut row = Row {
                    key: *k,
                    field_names: Arc::clone(&self.field_names_arc),
                    values: row_values,
                };
                Self::normalize_f64_string_row(&f64_cols, &mut row);
                row_values = row.values;
                return Some(Row {
                    key: *k,
                    field_names: Arc::clone(&self.field_names_arc),
                    values: row_values,
                });
            }
        }

        // 已旋转的列式块：key_index 定位 (block_idx, offset)，O(1) 索引 + 单行旋转。
        // evicted 空壳块防御：块被降级 Warm 后数据已 take，get_row 读空数据。
        // 点查路径的回提由调用方（backend get）负责——本方法 &self 无力回天，
        // 此处至少返回 None 并响亮暴露（跳过=该行"不存在"，比 panic 好定位）。
        if let Some((block_idx, offset)) = self.key_index.get(key)
            && let Some(block) = self.blocks.get(block_idx)
        {
            if block.evicted {
                tracing::error!(
                    table = %self.table_name, key, block_idx,
                    "get hit an evicted shell block (point-lookup path lacks forced re-fetch) — the row is temporarily invisible, data incomplete!"
                );
                return None;
            }
            return block.get_row(offset, &self.field_names_arc);
        }

        None
    }

    /// 点查（含单块 force 回提）：key 所在块若被降级 Warm，先回提再读。
    ///
    /// 与 `get` 的分工：`get` 是 &self（扫描内层/只读遍历用）；
    /// 本方法供 backend 点查入口用（拿 &mut 先回提，读路径正确性优先）。
    pub fn get_with_promote(&mut self, key: i64) -> Option<Row> {
        if let Some((block_idx, _)) = self.key_index.get(key)
            && self.blocks.get(block_idx).is_some_and(|b| b.evicted)
        {
            self.ensure_block_hot_force(block_idx);
        }
        self.get(key)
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
        // 🔴-13 修复：update/delete 每 op 无条件 flush buffer → 每次 update 把
        // 少量 buffer 行转成独立 pax 块（blocks 每 op +1，churn 浸泡 10 分钟
        // blocks 从 200 涨到 800，元数据膨胀 ~1MB/op——本机内存形态根因）。
        // 新策略：先查 buffer（不 flush 也能命中），只在 buffer 未命中且
        // blocks 可能含该 key 时才 flush（保守：key_index 查不到才 flush）。
        // buffer 命中时跳过 flush——buffer 内原地改零块增长。
        if let Some(pos) = self.buffer_compact.iter().position(|(k, _)| *k == key) {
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
        if let Some(pos) = self.buffer.iter().position(|(k, _)| *k == key) {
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
                        col.set(offset, cv);
                        col.compute_zone_map();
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

    /// 删除一行
    pub fn delete_row(&mut self, key: i64) -> bool {
        // 🔴-13 修复（同 update_row）：buffer 命中直接删条目，跳过 flush——
        // 否则每 op delete 把少量 buffer 行转成独立 pax 块（blocks 无界增长）。
        if let Some(pos) = self.buffer_compact.iter().position(|(k, _)| *k == key) {
            self.buffer_compact.remove(pos);
            return true;
        }
        if let Some(pos) = self.buffer.iter().position(|(k, _)| *k == key) {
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
    pub(super) fn reclaim_if_sparse(&mut self, block_idx: usize) {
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
            && (live * 2 >= block.row_count
                || dead < (BLOCK_SIZE / 2).min(block.row_count / 2))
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
        let new_block = Self::build_block_from_compact_values(
            &rows,
            &self.field_names,
            &self.field_types,
        );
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

    /// 列重命名（Plan52 RENAME COLUMN）：仅改 field_names + field_index，不动数据块。
    /// PaxTable 内部调用，需 Mutex 保护。
    pub fn rename_column(&mut self, old: &str, new: &str) -> PksResult<()> {
        let idx = self
            .field_names
            .iter()
            .position(|n| n == old)
            .ok_or_else(|| PksError::FieldNotFound(old.to_string()))?;

        // 重建 field_names + field_index（Arc 不可变，需替换）
        let mut new_names = self.field_names.clone();
        new_names[idx] = new.to_string();
        self.field_names = new_names;
        self.field_names_arc = Arc::new(self.field_names.clone());

        // 重建 field_index
        self.field_index.clear();
        for (i, name) in self.field_names.iter().enumerate() {
            self.field_index.insert(name.clone(), i);
        }

        Ok(())
    }

    /// 尾追加列（Plan52 ADD COLUMN）：仅改 field_names/types/index，不动数据块。
    /// 旧行该列值为 Null（V3 短行补 Null 语义）。PaxTable 内部调用，需 Mutex 保护。
    pub fn add_column(&mut self, field: &FieldDef) -> PksResult<()> {
        // 尾追加到 field_names（V3 只加不插中）
        self.field_names.push(field.name.clone());
        self.field_names_arc = Arc::new(self.field_names.clone());
        self.field_types.push(field.field_type.clone());
        self.field_index
            .insert(field.name.clone(), self.field_names.len() - 1);

        // DirtyBitmap 按新列数扩（旧块缺该列位，读取时按 col_idx 越界自动补 Null）
        self.dirty.push();

        Ok(())
    }
}

#[cfg(test)]
mod delete_row_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};

    fn table() -> crate::pax_backend::PaxTable {
        let entity = EntityDef {
            table_name: "dt".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut t = crate::pax_backend::PaxTable::new(&entity);
        t.insert_compact_batch(vec![
            (1, vec![pks_common::value::CompactValue::I64(1)]),
            (2, vec![pks_common::value::CompactValue::I64(2)]),
        ]);
        t.flush_buffer();
        t
    }

    #[test]
    fn delete_existing_row_true_and_count_drops() {
        let mut t = table();
        assert!(t.delete_row(1), "存在键删除 true");
        assert_eq!(t.scan_all().len(), 1, "剩 1 行");
        assert_eq!(t.aggregate_count(), 1);
    }

    #[test]
    fn delete_missing_row_false() {
        let mut t = table();
        assert!(!t.delete_row(999), "幽灵键 false");
        assert_eq!(t.scan_all().len(), 2, "数据未动");
    }

    #[test]
    fn delete_twice_second_false() {
        let mut t = table();
        assert!(t.delete_row(1));
        assert!(!t.delete_row(1), "二删同键 false（幂等）");
    }

    #[test]
    fn delete_all_rows_empty_scan() {
        let mut t = table();
        assert!(t.delete_row(1) && t.delete_row(2));
        assert!(t.scan_all().is_empty());
        assert_eq!(t.aggregate_count(), 0);
    }
}

#[cfg(test)]
mod update_row_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::value::CompactValue;

    fn table_2col() -> crate::pax_backend::PaxTable {
        let entity = EntityDef {
            table_name: "ut".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        };
        let mut t = crate::pax_backend::PaxTable::new(&entity);
        t.insert_compact_batch(vec![
            (1, vec![CompactValue::I64(1), CompactValue::I64(10)]),
            (2, vec![CompactValue::I64(2), CompactValue::I64(20)]),
        ]);
        t.flush_buffer();
        t
    }

    fn v_of(t: &crate::pax_backend::PaxTable, key: i64) -> i64 {
        t.scan_all()
            .iter()
            .find(|r| r.key == key)
            .and_then(|r| r.values.get(1).map(|v| v.to_json_value().as_i64().unwrap_or(-1)))
            .unwrap_or(-1)
    }

    #[test]
    fn update_existing_buffer_hit() {
        // buffer 命中路径（🔴-13：直改不 flush）
        let mut t = table_2col();
        let mut ups = std::collections::HashMap::new();
        ups.insert("v".to_string(), serde_json::json!(99));
        assert!(t.update_row(1, &ups), "存在键更新 true");
        assert_eq!(v_of(&t, 1), 99, "行已更新");
        assert_eq!(v_of(&t, 2), 20, "他行不动");
    }

    #[test]
    fn update_missing_row_no_effect() {
        let mut t = table_2col();
        let mut ups = std::collections::HashMap::new();
        ups.insert("v".to_string(), serde_json::json!(0));
        assert!(!t.update_row(999, &ups), "幽灵键 false");
        assert_eq!(t.scan_all().len(), 2, "幽灵键无副作用");
    }

    #[test]
    fn update_preserves_row_count() {
        let mut t = table_2col();
        let mut ups = std::collections::HashMap::new();
        ups.insert("v".to_string(), serde_json::json!(77));
        assert!(t.update_row(2, &ups));
        assert_eq!(t.aggregate_count(), 2, "更新不增删行");
    }
}

#[cfg(test)]
mod tombstone_reclaim_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::value::CompactValue;

    /// 多行表（单块）：删除过半触发块回收（tombstone 惰性重建）
    fn table_many(n: i64) -> crate::pax_backend::PaxTable {
        let entity = EntityDef {
            table_name: "tr".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut t = crate::pax_backend::PaxTable::new(&entity);
        let rows: Vec<(i64, Vec<CompactValue>)> = (1..=n)
            .map(|i| (i, vec![CompactValue::I64(i)]))
            .collect();
        t.insert_compact_batch(rows);
        t.flush_buffer();
        t
    }

    #[test]
    fn delete_over_half_triggers_reclaim_semantics() {
        // 10 行删 6（>50%）：存活行语义不变（回收重建对调用方透明）
        let mut t = table_many(10);
        for i in 1..=6 {
            assert!(t.delete_row(i), "删 {i}");
        }
        // 存活 4 行仍可全量扫出，键正确
        let rows = t.scan_all();
        let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
        assert_eq!(keys, vec![7, 8, 9, 10], "存活键集: {keys:?}");
        assert_eq!(t.aggregate_count(), 4);
    }

    #[test]
    fn delete_under_half_keeps_tombstones() {
        // 10 行删 3（<50%）：不触发重建——行为透明（行数语义为准）
        let mut t = table_many(10);
        for i in 1..=3 {
            assert!(t.delete_row(i));
        }
        assert_eq!(t.aggregate_count(), 7);
        let keys: Vec<i64> = t.scan_all().iter().map(|r| r.key).collect();
        assert_eq!(keys, (4..=10).collect::<Vec<_>>());
    }

    #[test]
    fn insert_row_i64_string_numeric_coercion() {
        // BATCH-28 27-🔴-2 回归锚点：tinyint(not null→I64) 列 INSERT '127.5'
        // 字符串原样落库 → 块推断 Str 列 → DF 读侧 non-nullable 崩。
        // 修复 = I64 列数字串按 MySQL ROUND（半远离零）矫正为整数落库。
        let entity = EntityDef {
            table_name: "t_coerce".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut t = crate::pax_backend::PaxTable::new(&entity);
        let mk = |s: &str| {
            let mut m = std::collections::HashMap::new();
            m.insert("id".to_string(), serde_json::json!(s));
            m
        };
        t.insert_row(1, mk("10"));
        t.insert_row(2, mk("127.5"));
        t.insert_row(3, mk("-0.5"));
        let rows = t.scan_all();
        let v: Vec<String> = rows
            .iter()
            .map(|r| r.get("id").map(|c| c.to_json_value().to_string()).unwrap_or_default())
            .collect();
        assert!(v.iter().any(|s| s == "10"), "整数串直落: {v:?}");
        assert!(v.iter().any(|s| s == "128"), "127.5 半远离零→128: {v:?}");
        assert!(v.iter().any(|s| s == "-1"), "-0.5 半远离零→-1: {v:?}");
    }

    #[test]
    fn full_delete_then_rescan_empty() {
        // 全删：块全空（reclaim 清壳路径）
        let mut t = table_many(6);
        for i in 1..=6 {
            assert!(t.delete_row(i));
        }
        assert!(t.scan_all().is_empty(), "全空");
        assert_eq!(t.aggregate_count(), 0);
    }
}

// ========================================================================
// 第十四批洼地清偿：with_persistence / F64 串值矫正 / 死行回收三臂。
// ========================================================================
#[cfg(test)]
mod r25_lifecycle_and_reclaim_tests {
    use super::*;
    use crate::columnar_store::{ColumnBlock, ColumnValue};
    use crate::tiered_store::{BlockHandle, BlockPersistence};
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use std::collections::HashMap;
    use std::sync::Arc;

    fn entity_f64() -> EntityDef {
        EntityDef {
            table_name: "t".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "f".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    struct NoopPersistence;

    impl BlockPersistence for NoopPersistence {
        fn write_block(
            &self,
            _: &str,
            _: usize,
            _: &crate::tiered_store::WarmBlock,
        ) -> Result<BlockHandle, String> {
            Ok(Vec::new())
        }
        fn read_block(
            &self,
            _: &str,
            _: usize,
            _: &BlockHandle,
        ) -> Result<Option<crate::tiered_store::WarmBlock>, String> {
            Ok(None)
        }
        fn delete_block(&self, _: &str, _: usize, _: &BlockHandle) -> Result<(), String> {
            Ok(())
        }
    }

    fn row_map(id: i64, f: serde_json::Value) -> HashMap<String, serde_json::Value> {
        let mut m = HashMap::new();
        m.insert("id".to_string(), serde_json::json!(id));
        m.insert("f".to_string(), f);
        m
    }

    /// builder 注入冷分层后端（93-99）。
    #[test]
    fn r25_with_persistence_builder() {
        let t = PaxTable::new(&entity_f64())
            .with_persistence(Arc::new(NoopPersistence));
        assert!(t.persistence.is_some(), "builder 应注入 persistence");
    }

    /// F64 列串值矫正双臂（104-122）：有限数字串转 Number，非有限（INF）保留串。
    #[test]
    fn r25_insert_row_f64_string_coercion() {
        let mut t = PaxTable::new(&entity_f64());
        t.insert_row(1, row_map(1, serde_json::json!("1.5")));
        t.insert_row(2, row_map(2, serde_json::json!("INF")));
        t.flush_buffer();
        let rows = t.scan_all();
        assert_eq!(rows.len(), 2);
        let f1 = rows.iter().find(|r| r.key == 1).expect("key 1").get("f").unwrap();
        assert!(
            matches!(f1, CompactValue::F64(v) if (v - 1.5).abs() < 1e-9),
            "有限串 \"1.5\" 读侧应为 F64(1.5): {f1:?}"
        );
        let f2 = rows.iter().find(|r| r.key == 2).expect("key 2").get("f").unwrap();
        assert!(
            matches!(f2, CompactValue::F64(v) if v.is_infinite()),
            "非有限 \"INF\" 经串通道读侧应为 F64(inf)（端到端非有限保真）: {f2:?}"
        );
    }

    fn int_block(keys: Vec<i64>) -> super::super::pax_blocks::PaxBlock {
        let n = keys.len();
        super::super::pax_blocks::PaxBlock {
            keys: keys.clone(),
            columns: vec![ColumnBlock::from_values(
                (0..n).map(|i| ColumnValue::I64(i as i64)).collect(),
            )],
            deleted: vec![false; n],
            row_count: n,
            bloom: None,
            evicted: false,
            estimated_size: 0,
        }
    }

    /// 回收三臂：稀疏早退 / 全死清壳 / 部分存活原地重建（384-469）。
    #[test]
    fn r25_reclaim_if_sparse_arms() {
        let mut t = PaxTable::new(&entity_f64());

        // 稀疏早退：100 行只删 1（live*2 >= row_count）→ 原样不动
        t.register_block(int_block((1..=100).collect()));
        assert!(t.delete_row(1));
        t.reclaim_if_sparse(0);
        assert_eq!(t.blocks[0].row_count, 100, "稀疏块应早退不回收");
        assert_eq!(t.blocks[0].keys.len(), 100);

        // 部分存活：100 行删 60。**delete_row 内部自带稀疏回收**（threshold:
        // live*2 < rc 且 dead ≥ rc/2 即触发）——删到第 51 个时已原地重建为
        // 49 行快照（keys 1051..=1099），后续 9 个删除只打标不再回收
        // （40*2 >= 49 早退）。手动 reclaim 同样早退。最终快照 = 49 行含
        // 9 个删除标记，块数不增殖（2026-08-20 块增殖事故的不变式）。
        t.register_block(int_block((1000..=1099).collect()));
        for k in 1000..1060 {
            assert!(t.delete_row(k));
        }
        let blocks_before = t.blocks.len();
        t.reclaim_if_sparse(1);
        assert_eq!(t.blocks.len(), blocks_before, "原地重建不增块");
        assert_eq!(t.blocks[1].row_count, 49, "内部回收快照 = 49 行");
        assert_eq!(t.blocks[1].keys.len(), 49);
        assert_eq!(t.blocks[1].deleted.iter().filter(|&&d| d).count(), 9, "后删 9 个只打标");

        // 全死：清壳归还
        t.register_block(int_block(vec![7, 8, 9]));
        for k in [7i64, 8, 9] {
            assert!(t.delete_row(k));
        }
        t.reclaim_if_sparse(2);
        assert_eq!(t.blocks[2].row_count, 0, "全死清壳");
        assert!(t.blocks[2].keys.is_empty());
    }
}
