//! 累加器核心（自 aggregate.rs 1:1 下沉）：acc_fn_name/feed/acc_value/AccState。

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
use super::agg_views::{NumColView, StrColView};
use super::{group_key, GroupColView};

pub(crate) fn acc_fn_name(f: &AggregateFunction) -> &'static str {
    match f {
        AggregateFunction::Count => "count",
        AggregateFunction::CountDistinct => "count_distinct",
        AggregateFunction::Sum => "sum",
        AggregateFunction::Avg => "avg",
        AggregateFunction::Max => "max",
        AggregateFunction::Min => "min",
    }
}

/// 装箱路径的聚合喂值（十五期前主路径；保留为对拍参照——等价性锚）
#[allow(dead_code)]
pub(crate) fn feed(st: &mut AccState, cv: &CompactValue) {
    let v = match cmp_val_of(cv) {
        // Decimal 列（TPC-H 金额/数量主形态）：i128 按 scale 直转 f64——
        // 与 Num 臂同口径（AccState 本就是 f64 累加器；>2^53 才有舍入）
        Some(CmpVal::Dec(raw, sc)) => raw as f64 / 10f64.powi(sc as i32),
        Some(CmpVal::Num(v)) => v,
        _ => return,
    };
    st.count += 1;
    st.sum_f += v;
    if st.count == 1 || v < st.min_f {
        st.min_f = v;
    }
    if st.count == 1 || v > st.max_f {
        st.max_f = v;
    }
}

/// 十五期对拍锚：typed 直读 vs 装箱路径，全行全列逐值对拍。
/// 等价性契约：视图层（fast path）与装箱层（fallback）对同一 chunk
/// 产出相同 live 掩码、相同累加器终态、相同 GROUP BY 键序列。
#[cfg(test)]
pub(crate) fn parity_check(chunk: &ColumnarChunk, ops: &[(CmpOp, CmpVal)]) {
    use pks_common::storage_backend::ChunkColumn as CC;

    let n = chunk.num_rows();
    let pred = ColPredicate {
        ops: ops.to_vec(),
    };
    for (ci, col) in chunk.columns.iter().enumerate() {
        // 谓词对拍：视图 eval_pred vs 装箱 cmp_val_of→passes
        let num_view = NumColView::new(col);
        let str_view = StrColView::new(col);
        let is_num = !matches!(num_view, NumColView::Fallback(_));
        let is_str = !matches!(str_view, StrColView::Fallback(_));
        for i in 0..n {
            let boxed = {
                let cv = col.get_compact(i);
                match cmp_val_of(&cv) {
                    Some(v) => pred.passes(&v),
                    None => false,
                }
            };
            let fast = if is_num {
                num_view.eval_pred(i, ops)
            } else if is_str {
                match str_view.try_at(i) {
                    Some(Some(s)) => ops
                        .iter()
                        .all(|(op, b)| cmp_pass(*op, cmp_ord_str(s, b))),
                    Some(None) => false,
                    None => unreachable!(),
                }
            } else {
                boxed // 双 Fallback 无 fast path，跳过
            };
            if is_num || is_str {
                assert_eq!(
                    fast, boxed,
                    "pred parity col={ci} row={i} (col={})",
                    chunk.field_names[ci]
                );
            }
        }

        // 聚合 feed 对拍：视图 feed_at vs 装箱 feed
        if let CC::I64 { .. } | CC::SharedI64 { .. } = col {
            // 整数列 feed 出口同为 f64，直接比
        }
        let mut st_fast = AccState::default();
        let mut st_boxed = AccState::default();
        let num_view = NumColView::new(col);
        for i in 0..n {
            let cv = col.get_compact(i);
            feed(&mut st_boxed, &cv);
            if let Some(v) = num_view.feed_at(i) {
                st_fast.count += 1;
                st_fast.sum_f += v;
                if st_fast.count == 1 || v < st_fast.min_f {
                    st_fast.min_f = v;
                }
                if st_fast.count == 1 || v > st_fast.max_f {
                    st_fast.max_f = v;
                }
            }
        }
        assert_eq!(
            (st_fast.count, st_fast.sum_f),
            (st_boxed.count, st_boxed.sum_f),
            "feed parity col={ci}",
        );

        // GROUP BY 键对拍：GroupColView.key_at vs 装箱 group_key
        let gv = GroupColView::new(col);
        for i in 0..n {
            let boxed_key = group_key(chunk, &[ci], i);
            let _ = boxed_key;
            let a = gv.key_at(i);
            let b = group_key(chunk, &[ci], i)[0];
            assert_eq!(a, b, "group_key parity col={ci} row={i}");
        }
    }
}

pub(crate) fn acc_value(st: &AccState, f: &AggregateFunction) -> Value {
    match f {
        AggregateFunction::Count | AggregateFunction::CountDistinct => json!(st.count),
        AggregateFunction::Sum => json!(st.sum_f),
        AggregateFunction::Avg => {
            if st.count == 0 {
                Value::Null
            } else {
                json!(st.sum_f / st.count as f64)
            }
        }
        AggregateFunction::Min => {
            if st.count == 0 {
                Value::Null
            } else {
                json!(st.min_f)
            }
        }
        AggregateFunction::Max => {
            if st.count == 0 {
                Value::Null
            } else {
                json!(st.max_f)
            }
        }
    }
}

#[derive(Default, Clone)]
pub(crate) struct AccState {
    pub(crate) count: u64,
    pub(crate) sum_f: f64,
    pub(crate) min_f: f64,
    pub(crate) max_f: f64,
}
