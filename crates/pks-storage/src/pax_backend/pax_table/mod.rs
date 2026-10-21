//! PAX 表管理模块
//!
//! PaxTable 是一张表的 PAX 存储，包含多个 PaxBlock 和写缓冲区

use super::sharded_key_index::ShardedKeyIndex;
use crate::aeris_filter::AerisFilter;
use crate::columnar_store::{BLOCK_SIZE, ColumnValue};
use crate::pax_double_buffer::DirtyBitmap;
use crate::pax_incremental::BlockDirtyMap;
use crate::tiered_store::{BlockPersistence, TieredStore};
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::error::{PksError, PksResult};
use pks_common::value::{CompactValue, Row};
use rustc_hash::FxHashMap;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

// ========================================================================
// PaxTable — 一张表的 PAX 存储
// ========================================================================

/// 单块的 cell 变更叠加层（方案 B：cell delta）。
///
/// 记录该块自上次**全量 flush** 以来的值变更 cell 坐标，以及是否发生过
/// 删除（结构性变更）。增量腿据此决定写 cell patch（只含变更 cell）还是
/// 退化为整块帧（含删除/追加或无 overlay 的块）。`has_delete` 守卫保证
/// cell patch 永不漏掉删除——避免数据丢失。
pub struct BlockCellOverlay {
    /// 值变更的 (col, row) 坐标（插入时去重）
    pub cells: Vec<(usize, usize)>,
    /// 该块是否发生过删除（结构性变更）→ 强制整块帧
    pub has_delete: bool,
}

impl BlockCellOverlay {
    fn new() -> Self {
        Self {
            cells: Vec::new(),
            has_delete: false,
        }
    }
}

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
    /// C-2 存储层 JSON 键 GIN：与 field_names/field_types 平行的列级开关
    /// （来自 EntityDef FieldDef.json_gin）。注册/盘载时对标记列建 posting。
    pub gin_flags: Vec<bool>,
    /// field_name → field_index 映射
    pub field_index: FxHashMap<String, usize>,
    /// 主键字段名（plan61 P0.3-② 块内二分判据）：PK hint 命中此列时，块
    /// `keys` 数组即该列的物理载体——sorted 块可用 partition_point 收窄行区间。
    /// 无主键表为 None（块内二分不启用）。
    pub pk_field_name: Option<String>,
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
    /// 方案 B cell delta：每块自上次全量 flush 以来的值变更 cell 坐标集合 +
    /// 结构性变更（删除）守卫。增量腿据此选 cell patch / 整块帧。
    /// 全量 flush 后清空；增量 save 不清（累积到下次全量）。
    pub cell_overlay: FxHashMap<usize, BlockCellOverlay>,
    /// 三层内存管理器
    pub tiered: TieredStore,
    /// 冷分层持久化后端（Phase 3 TieredStore-SharedWal 集成）
    pub persistence: Option<Arc<dyn BlockPersistence + Send + Sync>>,
    /// 聚类键列名（plan33 W1）：旋转时按此列排序使块 zone map 收缩。
    /// None = 不聚类（默认）。v1 唯一设键通道 = `recluster_table`；
    /// **v5 起盘上不再持久化（v1.13 裁决：TLV 尾段终结，cluster_by 迁
    /// EntityDef 表级承载，load 时从 entity 恢复）**——本字段保留为内存态。
    pub cluster_by: Option<String>,
    /// **写缓冲区下刷「主键升序」开关**（由 backend 的 `sort_cold_flush_by_pk`
    /// 下发；内存态，不落盘）。**默认开**（2026-10-07 起，`cold_flush_pk_sort_default`）。
    ///
    /// 与 `cluster_by` 的区别：`cluster_by` 是**显式**聚类键（可按任意列，
    /// 且由 `recluster_sorted` 做**全表**重排）；本开关是**隐式**按 row key
    /// 排序的轻量约定，作用在每次 `flush_buffer*` / `insert_compact_batch`，
    /// 使**新产出的每个块自身是一个 sorted run**——LSM 里 memtable flush
    /// 的标准形态（并肩/ memtable 排序后才写出 SSTable）。
    ///
    /// ⚠️ 生效范围：**每个块内部**主键升序（⇒ 未来可块内二分）；**块与块之间
    /// 仍可能重叠**（不同批次各自排序）⇒ 不保证全局有序。跨批次全局有序的手段：
    /// ① `recluster_sorted_by_pk`（按主键全表重排，本开关的「压实」形态）；
    /// ② 未来的 LSM compaction（多 sorted run 归并）。
    pub sort_flush_by_pk: bool,
    /// 写代际 seq（plan46 §4.1：v5 头原子性 seq，与 idx v3 配对校验）。
    /// 每次 flush 成功 bump；v4 文件加载后从 0 起（首个 v5 flush = 1）。
    pub seq: u64,
    /// per-key 系统列通道（AI 原生 `$vector` / `$vector_*`）。
    ///
    /// **不进入** `field_names` / `values` 位置数组——位置契约零冲击；逻辑
    /// schema 字段与既有按位置读取/过滤/SELECT 代码完全不变。系统列只在此
    /// 侧车以行主键（非 block/offset）为维度承载：块旋转/重建/重排/回收后
    /// 仍按 key 有效，无需搬运。
    ///
    /// 与 bitcask 行值 envelope 的 system section（`row_codec.rs`）语义同构，
    /// 是 PAX（列存无「非 schema 字段」落点）侧的对等载体。空表/非向量表
    /// 恒空，字节与内存零开销。见 docs/design/vector-durability.md §6.2/§6.3。
    pub system_values: FxHashMap<i64, HashMap<String, CompactValue>>,
}

// 层级修正：子模块 super 少一层
pub(super) use super::pax_blocks;
pub(super) use super::utils;

// ===== 模块拆分（2026-09-26，自原 899 行单文件按层拆出）=====
// 构造/持久化注入
mod table_init;
// 写路径（insert/update/delete + 稀疏回收）
mod table_write;
// 读路径（get/promote）
mod table_read;
// schema 变更（rename/add column）
mod table_schema;

pub(crate) use table_read::*;
pub(crate) use table_schema::*;
pub(crate) use table_write::*;

#[cfg(test)]
mod delete_row_tests;
#[cfg(test)]
mod r25_lifecycle_and_reclaim_tests;
#[cfg(test)]
mod tombstone_reclaim_tests;
#[cfg(test)]
mod update_row_tests;
