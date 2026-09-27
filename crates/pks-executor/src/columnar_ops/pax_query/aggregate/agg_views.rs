//! 列视图（自 aggregate.rs 1:1 下沉）：NumColView/StrColView/GroupColView + fnv1a/feed_f64_of。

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
use super::super::exec::PaxQueryPlan;
use super::super::live_mask::{cmp_ord_f64, cmp_ord_str, eval_live_mask, LiveBits};
use super::super::predicates::{cmp_pass, cmp_val_of, cmp_ord, ColPredicate, CmpOp, CmpVal};

/// 数值列直读视图：enum 借用零拷贝，i64/u64/f64/decimal 统一 f64 出口 +
/// decimal 原始 i128 出口（聚合精度口径与 feed 现状一致）
pub(crate) enum NumColView<'a> {
    I64(&'a [i64], &'a [bool]),
    U64(&'a [u64], &'a [bool]),
    F64(&'a [f64], &'a [bool]),
    Dec(&'a [i128], u8, &'a [bool]),
    /// Compact 逐值回退（含 Shared 外的其他形态）
    Fallback(&'a ChunkColumn),
}

impl<'a> NumColView<'a> {
    pub(crate) fn new(col: &'a ChunkColumn) -> Self {
        match col {
            ChunkColumn::I64 { values, nulls } => NumColView::I64(values, nulls.bits()),
            ChunkColumn::U64 { values, nulls } => NumColView::U64(values, nulls.bits()),
            ChunkColumn::F64 { values, nulls } => NumColView::F64(values, nulls.bits()),
            ChunkColumn::Decimal128 { values, scale, nulls } => {
                NumColView::Dec(values, *scale, nulls.bits())
            }
            ChunkColumn::SharedI64 { values, nulls } => NumColView::I64(values, nulls.bits()),
            ChunkColumn::SharedF64 { values, nulls } => NumColView::F64(values, nulls.bits()),
            ChunkColumn::SharedDecimal128 { values, scale, nulls } => {
                NumColView::Dec(values, *scale, nulls.bits())
            }
            other => NumColView::Fallback(other),
        }
    }

    #[inline]
    pub(crate) fn at_f64(&self, i: usize) -> Option<f64> {
        match self {
            NumColView::I64(v, n) => (!n[i]).then(|| v[i] as f64),
            NumColView::U64(v, n) => (!n[i]).then(|| v[i] as f64),
            NumColView::F64(v, n) => (!n[i]).then(|| v[i]),
            NumColView::Dec(v, sc, n) => {
                (!n[i]).then(|| v[i] as f64 / 10f64.powi(*sc as i32))
            }
            NumColView::Fallback(col) => feed_f64_of(&col.get_compact(i)),
        }
    }

    /// 谓词求值（数值列）：Dec 列走 i128 精确比较（与装箱路径的
    /// `cmp_ord` (Dec,Num) 臂逐字一致——f64 浮化在大额 decimal 会失序），
    /// 其余数值列 f64 比较（装箱路径同口径）。
    #[inline]
    pub(crate) fn eval_pred(&self, i: usize, ops: &[(CmpOp, CmpVal)]) -> bool {
        match self {
            NumColView::Dec(v, sc, nulls) => {
                if nulls[i] {
                    return false; // NULL 一律不放行（含 $ne）
                }
                let pow = 10f64.powi(*sc as i32);
                ops.iter().all(|(op, bound)| {
                    let ord = match bound {
                        CmpVal::Num(b) => Some(v[i].cmp(&((*b * pow).round() as i128))),
                        CmpVal::Dec(b, sb) => {
                            // 界同为 Dec（理论上 JSON 不产，完整起见 rescale 对齐）
                            let target = (*sc).max(*sb);
                            match (
                                pks_common::decimal::rescale_i128(v[i], *sc, target),
                                pks_common::decimal::rescale_i128(*b, *sb, target),
                            ) {
                                (Some(x), Some(y)) => Some(x.cmp(&y)),
                                _ => None,
                            }
                        }
                        CmpVal::Str(_) => None,
                    };
                    cmp_pass(*op, ord)
                })
            }
            _ => match self.at_f64(i) {
                Some(v) => ops.iter().all(|(op, bound)| cmp_pass(*op, cmp_ord_f64(v, bound))),
                None => false,
            },
        }
    }
}

/// Compact 回退载体的数值出口（feed 语义复用）
pub(crate) fn feed_f64_of(cv: &CompactValue) -> Option<f64> {
    match cmp_val_of(cv) {
        Some(CmpVal::Dec(raw, sc)) => Some(raw as f64 / 10f64.powi(sc as i32)),
        Some(CmpVal::Num(v)) => Some(v),
        _ => None,
    }
}

/// 字符串列直读视图：&str 出口零分配（原路径每值 String 堆分配）
pub(crate) enum StrColView<'a> {
    VarStr(&'a [u8], &'a [u32], &'a [bool]),
    Fallback(&'a ChunkColumn),
}

impl<'a> StrColView<'a> {
    pub(crate) fn new(col: &'a ChunkColumn) -> Self {
        match col {
            ChunkColumn::VarStr { bytes, offsets, nulls } => {
                StrColView::VarStr(bytes, offsets, nulls.bits())
            }
            ChunkColumn::SharedVarStr { buf, nulls } => {
                StrColView::VarStr(buf.raw_bytes(), buf.offsets(), nulls.bits())
            }
            other => StrColView::Fallback(other),
        }
    }

    /// 三态出口：None = 非 typed 载体（调用方落装箱路径）；Some(None) = NULL；
    /// Some(Some(s)) = 借用字符串（零分配）
    #[inline]
    pub(crate) fn try_at(&self, i: usize) -> Option<Option<&'a str>> {
        match self {
            StrColView::VarStr(bytes, offsets, nulls) => {
                if *nulls.get(i).unwrap_or(&true) {
                    return Some(None);
                }
                let (s, e) = (
                    *offsets.get(i).unwrap_or(&0) as usize,
                    *offsets.get(i + 1).unwrap_or(&0) as usize,
                );
                Some(bytes.get(s..e).and_then(|b| std::str::from_utf8(b).ok()))
            }
            StrColView::Fallback(_) => None,
        }
    }
}

/// 二十三期：sum/count/avg 族聚合列的行级特化描述（预编译出 spec 迭代
/// 与 function 枚举分发）。count(*) 无列（field=None）用 col=None 标记；
/// min/max 聚合或 Fallback 载体不满足特化条件（调用方回退 feed_row）。
pub(crate) struct SpecAggCol<'a> {
    pub(crate) col: Option<&'a NumColView<'a>>,
    pub(crate) is_count_only: bool, // count(*)：无列，活行即计数
}
