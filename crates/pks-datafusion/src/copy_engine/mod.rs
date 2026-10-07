//! `CopyEngine` — 统一复制引擎（路径A：一次性迁移 + 路径B：联邦查询按需复制共用）。
//!
//! ## 核心设计（plans/2.dashboard数据导入导出.md）
//!
//! 两条路径共享同一个 `CopyEngine.copy()`，区别只在 WHERE 条件：
//! - **路径A（一次性迁移）**：condition = "1=1"（全量复制）
//! - **路径B（联邦查询按需）**：condition = "<用户查询条件>"（按需复制）
//!
//! ## 复制流程
//!
//! ```text
//! ExternalTableProvider (DataFusion scan)
//!         │
//!         ▼
//! RecordBatch（Arrow 列存）
//!         │
//!         ▼
//! RecordBatch → Vec<Row>（arrow_conv）
//!         │
//!         ▼
//! StorageBackend::insert_many()（PKS 写入）
//!         │
//!         ▼
//! ForeignTableMeta.rows_copied += N
//! ```
//!
//! ## 对外 API
//!
//! ```text
//! let engine = CopyEngine::new(pks_db, session_ctx);
//!
//! // 路径A：全量复制
//! engine.copy("external.orders", "orders", "1=1", WriteMode::Append).await?;
//!
//! // 路径B：按需复制（联邦查询触发）
//! engine.copy("external.orders", "orders", "order_date >= '2024-01-01'", WriteMode::Upsert).await?;
//! ```

use crate::datafusion::foreign_provider::{ExternalSourceKind, ForeignTableMeta};
use crate::datafusion::{PksSessionContext, arrow_conv, quote_ident};
use crate::engine::PksDb;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::error::PksResult;
use crate::storage::pks_backend::{CompactValue, StorageBackend};
use datafusion::arrow::record_batch::RecordBatch;
use std::collections::HashMap;
use std::sync::Arc;

// ===== 写入模式 =====

/// 数据写入模式。

// ===== 模块拆分（2026-09-26，自原 2041 行单文件按层拆出）=====
// CopyEngine 构建器与主复制流程
mod engine_head;
mod engine_builders;
mod engine_copy;
mod engine_progress;
// 外部表内省（table_exists/count/infer）
mod engine_introspect;
// 工具函数（quote_col/加密/校验和）
mod engine_utils;
// 外部表元数据持久化（__foreign_tables）
mod foreign_meta;

pub use engine_head::*;
pub use foreign_meta::*;
pub(crate) use engine_builders::*;
pub(crate) use engine_copy::*;
pub(crate) use engine_progress::*;
pub(crate) use engine_introspect::*;
pub(crate) use engine_utils::*;

#[cfg(test)]
mod kind_roundtrip_tests;
#[cfg(test)]
mod copy_engine_deep_tests;
#[cfg(all(test, feature = "failpoints"))]
mod copy_batch_fp_tests;
