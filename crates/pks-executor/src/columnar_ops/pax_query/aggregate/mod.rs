//! 聚合域（aggregate.rs 拆分后主链：group_key + parity_check + 类型 re-export）。

//! 聚合与 GROUP BY（自 pax_query.rs 1:1 下沉）：累加器 / 列视图 / 分组键 / 部分聚合 + parity_check。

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
use super::exec::PaxQueryPlan;
use super::live_mask::{cmp_ord_f64, cmp_ord_str, eval_live_mask, LiveBits};
use super::predicates::{cmp_pass, cmp_val_of, cmp_ord, ColPredicate, CmpOp, CmpVal};

/// GROUP BY 键：分组列值哈希序列（f64 bits / 字符串 FNV / NULL 自成一组）
/// 装箱路径的 GROUP BY 键（十五期前主路径；保留为对拍参照——等价性锚）
#[allow(dead_code)]
pub(crate) fn group_key(chunk: &ColumnarChunk, cols: &[usize], row: usize) -> Vec<u64> {
    cols.iter()
        .map(|&ci| {
            match chunk.columns[ci].get_compact(row) {
                CompactValue::I64(x) => x as u64,
                CompactValue::U64(x) => x,
                CompactValue::F64(x) => x.to_bits(),
                CompactValue::Null => u64::MAX,
                other => match cmp_val_of(&other) {
                    Some(CmpVal::Num(v)) => v.to_bits(),
                    Some(CmpVal::Str(s)) => fnv1a(s.as_bytes()),
                    // Dec：raw+scale 逐字节哈希（同列 scale 恒定，等值必同键；
                    // 不能落 _ 臂——那会把所有不同金额塌成一组）
                    Some(CmpVal::Dec(raw, sc)) => {
                        let mut bytes = raw.to_le_bytes().to_vec();
                        bytes.push(sc);
                        fnv1a(&bytes)
                    }
                    _ => u64::MAX,
                },
            }
        })
        .collect()
}

/// 十五期：GROUP BY 键列 typed 直读（一次 match；键哈希与 group_key 逐字
/// 同构——等值必同键，等价性由既有 8 测 + 新增对拍锁定）
pub(crate) enum GroupColView<'a> {
    I64(&'a [i64], &'a [bool]),
    U64(&'a [u64], &'a [bool]),
    F64(&'a [f64], &'a [bool]),
    Str(&'a [u8], &'a [u32], &'a [bool]),
    Dec(&'a [i128], u8, &'a [bool]),
    Fallback(&'a ChunkColumn),
}

impl<'a> GroupColView<'a> {
    pub(crate) fn new(col: &'a ChunkColumn) -> Self {
        match col {
            ChunkColumn::I64 { values, nulls } => GroupColView::I64(values, nulls.bits()),
            ChunkColumn::U64 { values, nulls } => GroupColView::U64(values, nulls.bits()),
            ChunkColumn::F64 { values, nulls } => GroupColView::F64(values, nulls.bits()),
            ChunkColumn::SharedI64 { values, nulls } => GroupColView::I64(values, nulls.bits()),
            ChunkColumn::SharedF64 { values, nulls } => GroupColView::F64(values, nulls.bits()),
            ChunkColumn::VarStr { bytes, offsets, nulls } => {
                GroupColView::Str(bytes, offsets, nulls.bits())
            }
            ChunkColumn::SharedVarStr { buf, nulls } => {
                GroupColView::Str(buf.raw_bytes(), buf.offsets(), nulls.bits())
            }
            ChunkColumn::Decimal128 { values, scale, nulls } => {
                GroupColView::Dec(values, *scale, nulls.bits())
            }
            ChunkColumn::SharedDecimal128 { values, scale, nulls } => {
                GroupColView::Dec(values, *scale, nulls.bits())
            }
            other => GroupColView::Fallback(other),
        }
    }

    #[inline]
    pub(crate) fn key_at(&self, i: usize) -> u64 {
        match self {
            GroupColView::I64(v, n) => {
                if n.get(i).copied().unwrap_or(true) {
                    u64::MAX
                } else {
                    v[i] as u64
                }
            }
            GroupColView::U64(v, n) => {
                if n.get(i).copied().unwrap_or(true) {
                    u64::MAX
                } else {
                    v[i]
                }
            }
            GroupColView::F64(v, n) => {
                if n.get(i).copied().unwrap_or(true) {
                    u64::MAX
                } else {
                    v[i].to_bits()
                }
            }
            GroupColView::Str(bytes, offsets, n) => {
                if n.get(i).copied().unwrap_or(true) {
                    return u64::MAX;
                }
                let (s, e) = (
                    *offsets.get(i).unwrap_or(&0) as usize,
                    *offsets.get(i + 1).unwrap_or(&0) as usize,
                );
                match bytes.get(s..e) {
                    Some(b) => fnv1a(b),
                    None => u64::MAX,
                }
            }
            GroupColView::Dec(v, sc, n) => {
                if n.get(i).copied().unwrap_or(true) {
                    return u64::MAX;
                }
                let mut bytes = v[i].to_le_bytes().to_vec();
                bytes.push(*sc);
                fnv1a(&bytes)
            }
            GroupColView::Fallback(col) => match col.get_compact(i) {
                CompactValue::I64(x) => x as u64,
                CompactValue::U64(x) => x,
                CompactValue::F64(x) => x.to_bits(),
                CompactValue::Null => u64::MAX,
                other => match cmp_val_of(&other) {
                    Some(CmpVal::Num(v)) => v.to_bits(),
                    Some(CmpVal::Str(s)) => fnv1a(s.as_bytes()),
                    Some(CmpVal::Dec(raw, sc)) => {
                        let mut bytes = raw.to_le_bytes().to_vec();
                        bytes.push(sc);
                        fnv1a(&bytes)
                    }
                    _ => u64::MAX,
                },
            },
        }
    }
}

/// NumColView 的聚合喂值出口（feed 语义：Dec/Num → Some(f64)，NULL/其他 → None）
impl NumColView<'_> {
    #[inline]
    pub(crate) fn feed_at(&self, i: usize) -> Option<f64> {
        self.at_f64(i)
    }
}

pub(crate) fn fnv1a(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &x in b {
        h ^= x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

// ── 十五期：typed 直读视图（谓词/聚合/gROUP BY 热循环去装箱）────────────
//
// 十四期 SF=10 实测：瓶颈不在存储解码（210ms/全程）而在执行器——
// get_compact 每值构造 CompactValue 枚举（字符串列还 to_string 堆分配）
// ×4200 万次/题。本层对 chunk 列做**一次 match**，把 typed 载体借成
// 静态类型切片直读；Compact 回退载体保留逐值路径（行为等价兜底）。

mod agg_acc;
mod agg_build;
mod agg_views;

pub(crate) use agg_acc::{acc_fn_name, acc_value, feed, AccState};
#[cfg(test)]
pub(crate) use agg_acc::parity_check;
pub(crate) use agg_build::*;
pub(crate) use agg_views::{feed_f64_of, NumColView, StrColView};
