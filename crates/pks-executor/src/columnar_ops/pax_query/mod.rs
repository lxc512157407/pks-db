//! PAX 查询引擎（pax_query.rs 目录化 1:1 下沉）。

//! DSQP 原生列式查询引擎（BATCH-15 十四期）
//!
//! 设计定位（用户拍板路线）：DSQP 是主打协议，解析/执行/存储两段全自有——
//! 谓词与聚合直接打在 `ColumnarChunk` 的 `ChunkColumn` 原生类型上
//! （FORBP 解码产物 SharedI64/SharedVarStr/…，帧缓存生效），**零 Arrow、
//! 零 DataFusion、零行式回退**。与 SQL 兜底线（pks_provider → DataFusion）
//! 物理隔离：同数据同查询的性能对比即"存储原生执行 vs 引擎+适配层"的直接证据。
//!
//! 能力面（本批）：
//! - 谓词：Mongo 风格 `{col: {"$gte":a,"$lt":b}}`（裸值=Eq，同列多算子 AND）；
//!   数值 I64/U64/F64/Date、VarStr、Decimal128（rescale 对齐）全臂
//! - 聚合：AggregateSpec（count/sum/avg/min/max），多列 GROUP BY hash 聚合
//! - 扫描源：`StorageBackend::scan_columns`（PaxBackend 覆写=真列式 chunk；
//!   bitcask 行存引擎自动回退 `from_rows` 兜底，行为一致）
//!
//! gap 清单（有意不做，逐期补）：多表 join、ORDER BY TOP-K（全量物化后
//! 排序）、子查询/EXISTS。
//!
//! 铁律自检：纯新增模块 + dispatch 单点路由，不写进任何现有执行路径。

use crate::DsqpExecutor;
use crate::error::PksError;
use crate::error::PksResult;
use crate::protocol::{AggregateFunction, AggregateSpec, DsqpRequest, DsqpResponse};
use pks_common::storage_backend::{ChunkColumn, ColumnarChunk};
use pks_common::value::CompactValue;
use serde_json::{json, Value};
use std::collections::HashMap;

mod aggregate;
mod exec;
mod live_mask;
mod predicates;

#[cfg(test)]
pub(crate) use aggregate::parity_check;
pub(crate) use exec::*;
pub(crate) use live_mask::{LiveBits, eval_live_mask};
pub(crate) use predicates::{ColPredicate, CmpOp, CmpVal, compile_predicates, compile_range_hints};
