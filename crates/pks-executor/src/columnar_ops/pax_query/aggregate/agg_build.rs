//! 聚合组装（自 aggregate.rs 1:1 下沉）：compile_spec_agg_cols/feed_row 族/chunk_partial_agg。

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
use super::agg_acc::AccState;
use super::agg_views::{NumColView, StrColView, SpecAggCol};
use super::GroupColView;

/// 分组聚合行循环的特化快路径判定：全部聚合 ∈ {count,sum,avg} 且有列的
/// 聚合列都是 typed 数值视图。满足则预编译 SpecAggCol 数组，行循环每行
/// N 次内联 (count++, sum+=v, min/max 更新)，免 feed_row 的 function
/// 枚举 match 与 feed_at Option 分发（Q1 形态 2240 万次分发是主税——
/// 二十二期归因）。
fn compile_spec_agg_cols<'a>(
    spec: &AggregateSpec,
    agg_cols: &'a [Option<NumColView<'a>>],
) -> Option<Vec<SpecAggCol<'a>>> {
    let mut out = Vec::with_capacity(spec.aggregates.len());
    for (ai, af) in spec.aggregates.iter().enumerate() {
        let ok_fn = matches!(
            af.function,
            AggregateFunction::Count | AggregateFunction::Sum | AggregateFunction::Avg
        );
        if !ok_fn {
            return None; // min/max/count_distinct：回退通用
        }
        match &agg_cols[ai] {
            Some(view) if !matches!(view, NumColView::Fallback(_)) => {
                out.push(SpecAggCol {
                    col: Some(view),
                    is_count_only: false,
                });
            }
            None if af.field.is_none() => {
                // count(*)：无聚合列
                if matches!(af.function, AggregateFunction::Count) {
                    out.push(SpecAggCol {
                        col: None,
                        is_count_only: true,
                    });
                } else {
                    return None; // sum/avg 无列：语义上是空输入，回退通用
                }
            }
            _ => return None, // Fallback 载体或列缺失：回退通用
        }
    }
    Some(out)
}

/// 二十三期：特化行喂入——与 feed_row 语义逐字一致（count/sum_f/min_f/
/// max_f 四件套），但消 function 枚举 match 与 feed_at 的 None 分支
///（调用点已保证 typed 视图存在）。NULL 行为：feed_at None 时跳过该
/// 聚合（count(*) 除外——它无列恒计）。
#[inline]
fn feed_row_spec(accs: &mut [AccState], cols: &[SpecAggCol], i: usize) {
    for (ai, sc) in cols.iter().enumerate() {
        let st = &mut accs[ai];
        match sc.col {
            Some(view) => {
                if let Some(v) = view.feed_at(i) {
                    st.count += 1;
                    st.sum_f += v;
                    if st.count == 1 || v < st.min_f {
                        st.min_f = v;
                    }
                    if st.count == 1 || v > st.max_f {
                        st.max_f = v;
                    }
                }
            }
            None => st.count += 1, // count(*)
        }
    }
}

/// 十七期：单行喂聚合（从主循环提取；语义与十六期行内联逐字一致）
fn feed_row(accs: &mut [AccState], agg_cols: &[Option<NumColView>], spec: &AggregateSpec, i: usize) {
    for (ai, af) in spec.aggregates.iter().enumerate() {
        match &agg_cols[ai] {
            Some(view) => {
                if let Some(v) = view.feed_at(i) {
                    let st = &mut accs[ai];
                    st.count += 1;
                    st.sum_f += v;
                    if st.count == 1 || v < st.min_f {
                        st.min_f = v;
                    }
                    if st.count == 1 || v > st.max_f {
                        st.max_f = v;
                    }
                }
            }
            None => {
                if matches!(af.function, AggregateFunction::Count) {
                    accs[ai].count += 1;
                }
            }
        }
    }
}

impl AccState {
    /// 十九期：部分聚合归并（sum/count/min/max 四件套交换律；全局聚合与
    /// 分组聚合的 chunk 级并行归并用）。语义与串行逐行喂完全一致——
    /// min/max 对"跨 chunk 序"不敏感，sum 浮点结合序与串行版本可能差
    /// 末位 ULP（与 SQL 线 DataFusion 并行聚合同口径，非确定性来源）。
    pub(crate) fn merge_from(&mut self, other: AccState) {
        if other.count == 0 {
            return;
        }
        if self.count == 0 {
            *self = other;
            return;
        }
        self.count += other.count;
        self.sum_f += other.sum_f;
        if other.min_f < self.min_f {
            self.min_f = other.min_f;
        }
        if other.max_f > self.max_f {
            self.max_f = other.max_f;
        }
    }
}

/// 十九期：chunk 级部分聚合（并行执行单元——谓词掩码 + 全局/分组局部聚合）
pub(crate) struct PartialAgg {
    /// 无分组列时的全局累加器（有分组列时为 None）
    pub(crate) global: Option<Vec<AccState>>,
    /// 分组聚合的局部组表（display 值取该 chunk 首见行）
    pub(crate) groups: HashMap<Vec<u64>, (Vec<Value>, Vec<AccState>)>,
}

pub(crate) fn chunk_partial_agg(chunk: &ColumnarChunk, plan: &PaxQueryPlan) -> Option<PartialAgg> {
    let spec = plan.agg.as_ref()?;
    if chunk.num_rows() == 0 {
        return None; // 空 chunk 不产出（等价串行版 continue）
    }
    let live = eval_live_mask(chunk, &plan.predicates);
    let agg_cols: Vec<Option<NumColView>> = spec
        .aggregates
        .iter()
        .map(|af| {
            af.field
                .as_ref()
                .and_then(|f| chunk.field_names.iter().position(|n| n == f))
                .map(|ci| NumColView::new(&chunk.columns[ci]))
        })
        .collect();

    // 全局聚合快路径（十七期语义原样搬移：count(*) popcount 免行遍历）
    if spec.group_by.is_empty() {
        let mut accs = vec![AccState::default(); spec.aggregates.len()];
        let count_only = spec.aggregates.iter().all(
            |af| af.field.is_none() && matches!(af.function, AggregateFunction::Count),
        );
        if count_only {
            let n_live = live.count_ones();
            for (ai, af) in spec.aggregates.iter().enumerate() {
                if matches!(af.function, AggregateFunction::Count) {
                    accs[ai].count = n_live;
                }
            }
        } else {
            for i in 0..chunk.num_rows() {
                if !live.get(i) {
                    continue;
                }
                feed_row(&mut accs, &agg_cols, spec, i);
            }
        }
        return Some(PartialAgg {
            global: Some(accs),
            groups: HashMap::new(),
        });
    }

    // 分组聚合（十七期零分配组键语义搬移）
    let group_idx: Vec<usize> = spec
        .group_by
        .iter()
        .filter_map(|g| chunk.field_names.iter().position(|f| f == g))
        .collect();
    let group_views: Vec<GroupColView> = group_idx
        .iter()
        .map(|&ci| GroupColView::new(&chunk.columns[ci]))
        .collect();

    // 二十二期（负结果封存）：低基数码上聚合（DuckDB 板斧①我们层版）
    // 两轮实测不过门——单列版 Q1 不命中（双列组键），多列码化版 Q1
    // 95~99ms vs 基线 92~94（净负）。归因：Q1 形态 6 组小表 HashMap
    // 近似 O(1)，组键哈希本非主税；真实主税 = 6×feed_row 逐行聚合分发
    //（match + AccState 更新×6/行）。码化首遍+拼包两趟扫描反而多付。
    // 下一形态：聚合器特化（sum 只加/count 只数，消 match 分发）。

    let mut key_buf: Vec<u64> = Vec::with_capacity(group_views.len());
    let mut groups: HashMap<Vec<u64>, (Vec<Value>, Vec<AccState>)> = HashMap::new();
    // 二十三期：sum/count/avg 族 + typed 列的行循环特化（消 function 枚举
    // match 与 feed_at Option 分发）；不满足条件回退 feed_row 通用路径。
    let spec_cols = compile_spec_agg_cols(spec, &agg_cols);
    for i in 0..chunk.num_rows() {
        if !live.get(i) {
            continue;
        }
        key_buf.clear();
        for gv in &group_views {
            key_buf.push(gv.key_at(i));
        }
        let entry = match groups.get_mut(&key_buf) {
            Some(e) => e,
            None => {
                let display: Vec<Value> = group_idx
                    .iter()
                    .map(|&ci| chunk.columns[ci].get_compact(i).to_json_value())
                    .collect();
                groups.insert(
                    key_buf.clone(),
                    (display, vec![AccState::default(); spec.aggregates.len()]),
                );
                groups.get_mut(&key_buf).expect("just inserted")
            }
        };
        match &spec_cols {
            Some(cols) => feed_row_spec(&mut entry.1, cols, i),
            None => feed_row(&mut entry.1, &agg_cols, spec, i),
        }
    }
    Some(PartialAgg {
        global: None,
        groups,
    })
}



// ── 计划解析 ────────────────────────────────────────────────────────────
