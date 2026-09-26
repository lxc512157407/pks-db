//! 迁移后验证（Plan3 六）—— 对比源表与目标表数据一致性。
//!
//! 验证维度：
//! 1. 行数一致性（源 vs 目标）
//! 2. 字段数量（源 schema vs 目标 entity）
//! 3. 精度风险（复用 `MappingEngine` 的风险检测：PrecisionLoss / TypeNarrowing）
//! 4. 抽样比对（前 N 行逐字段比较，标记一致/警告/不一致）
//! 5. 主键唯一性（目标表主键值是否重复）
//! 6. 空值丢失（源非空 → 目标变空的字段，基于抽样比对）
//!
//! # 自包含设计
//!
//! 本模块**不依赖迁移任务模型**——`verify_migration()` 直接接收源表名与目标表名，
//! 两者都必须已注册为 DataFusion catalog（PKS 本地表或外部表均可查询）。
//! 调方（通常是 `/api/migration/verify` handler）负责外部文件的临时注册与注销。

use crate::datafusion::arrow_conv::record_batches_to_rows;
use crate::datafusion::mapping_engine::{MappingEngine, RiskLevel};
use crate::datafusion::{PksSessionContext, quote_ident};
use crate::engine::PksDb;
use crate::error::PksResult;
use datafusion::arrow::array::Int64Array;
use datafusion::arrow::record_batch::RecordBatch;
use serde::{Deserialize, Serialize};

// ===== 数据结构 =====

// ===== 模块拆分（2026-09-26，自原 1291 行单文件按层拆出）=====
// 报告类型：VerificationStatus/SampleStatus/SampleComparison/VerificationReport
mod report_types;
// 主校验流程 verify_migration
mod verify_main;
// 目标探针/PK 唯一性/null 丢失/行数/schema
mod checks;
// 采样对比（schema/行集/值）
mod sample;
// 行归一化与值对比工具
mod normalize;

pub use report_types::*;
pub use verify_main::*;
pub(crate) use checks::*;
pub(crate) use normalize::*;
pub(crate) use sample::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod verification_status_tests;
