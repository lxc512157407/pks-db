//! `PksScanExec` — plan29：PKS 列直出的流式 `ExecutionPlan`。
//!
//! 取代此前"scan_columns 全量 gather → 循环转 batch → `MemTable::try_new` 包装"
//! 的 eager 路径（`pks_provider.rs` 列直出分支）。语义不变，物化方式改变：
//! - **分区 = chunk**：每分区一个 `ColumnarChunk`，分区数与旧 MemTable 路径
//!   （每 partition 一个 batch 向）一致，DataFusion 分区级并行不回退。
//! - **惰性转换**：chunk→RecordBatch 只在流被 poll 时发生（`futures::stream::once`
//!   以及 `RecordBatchStreamAdapter`），首行延迟不再等于全表转换完成。
//!   chunk 在 `execute` 时按值 take 出、所有权移交 `columnar_chunk_into_record_batch`
//!   （内部 `Buffer::from_vec` 消费 `Vec`），转完即弃——峰值内存从
//!   "全表 chunks + 全部 batches 双份驻留"降到"chunks + 在途单 batch"。
//! - **空表**：0 行 batch 维持 schema（与旧路径空分区语义一致）。
//! - **空投影**（count(*) 等无列聚合）：0 列 batch 用 `row_count` 钉住块行数
//!   （旧路径由 MemTable 应用空投影达成同一语义）。
//!
//! plan36 S2 新增 `Streaming` 源：lazy 块扫描的 chunk 来自共享迭代器（按需
//! 解压、即产即弃），多分区 work-stealing 抢 chunk——内存界 = 在飞块 × 并发
//! 分区，与表规模解耦（SF=3 的入场券）。`Chunks` 源语义与 plan29 完全不变。

use crate::datafusion::arrow_conv::columnar_chunk_into_record_batch;
use crate::entity::FieldDef;
use crate::storage::pks_backend::ColumnarChunk;
use datafusion::arrow::datatypes::SchemaRef;
use datafusion::arrow::record_batch::{RecordBatch, RecordBatchOptions};
use datafusion::common::{DataFusionError, Result, Statistics};
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::physical_expr::{EquivalenceProperties, Partitioning, PhysicalSortExpr};
use datafusion::physical_plan::execution_plan::{Boundedness, EmissionType};
use datafusion::physical_plan::filter_pushdown::{
    ChildPushdownResult, FilterPushdownPhase, FilterPushdownPropagation,
    PushedDown,
};
use datafusion::physical_plan::metrics::{
    BaselineMetrics, ExecutionPlanMetricsSet, MetricBuilder, MetricsSet,
};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::{
    DisplayAs, DisplayFormatType, ExecutionPlan, PlanProperties,
};
use std::fmt;
use std::sync::{Arc, Mutex};

/// C-2 深化：读取存储层 GIN 剪枝计数快照（(candidate_rows, pruned_rows)）。
/// 存储层全局原子 + 快照口径（与 `zone_map_snapshot` 同款），provider 侧
/// 取扫描前基线、流尽/扫完后取终值，按差值回填到本 plan 的 PruningMetrics。
#[inline]
pub(crate) fn current_gin_prune_snapshot() -> (u64, u64) {
    crate::storage::pks_backend::gin_prune_snapshot()
}

/// plan36 §10.5 分区合并上限：流式扫描分区数封顶值。
/// 选 32 = 机器核数 × 冗余度（work-stealing 吃满核），历史 29297 微分区
/// 的调度/微聚合税见 new_streaming 注释。
const MAX_PARTITIONS: usize = 32;

// ===== 模块拆分（2026-09-26，自原 1553 行单文件按层拆出）=====
// 扫描源枚举与构造（impl PksScanExec 第一块）
mod scan_source;
// Debug/DisplayAs
mod scan_fmt;
// ExecutionPlan trait 实现
mod exec_plan;
mod pushdown;
// 第二 impl 块（辅助构造/投影）与 owner 剪枝
mod scan_helper;

pub(crate) use exec_plan::*;
pub(crate) use scan_fmt::*;
pub(crate) use scan_helper::*;
pub(crate) use scan_source::*;

// 定向公开出口：文件拆分后 scan_source 转私有模块，但 PksScanExec 是
// tests/plan44_idx_stats_tests.rs（根包 plan44 索引统计基准）经
// pks_db::datafusion::pks_scan_exec 引用的公开契约，其余内部项维持 pub(crate)。
pub use scan_source::PksScanExec;

#[cfg(test)]
mod scan_exec_construct_tests;
#[cfg(test)]
mod scan_exec_deep_tests;
#[cfg(test)]
mod scan_exec_pushdown_r15d_tests;
