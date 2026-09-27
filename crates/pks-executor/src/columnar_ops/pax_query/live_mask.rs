//! 活行位图与谓词求值（自 pax_query.rs 1:1 下沉）：wordwise 向量化 + 回退逐行。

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
use super::aggregate::{NumColView, StrColView};
use super::predicates::{cmp_ord, cmp_pass, cmp_val_of, CmpOp, CmpVal, ColPredicate};

/// 行级 live 位集（十七期：`Vec<bool>` → u64 位字）。
/// 6M 行掩码 6MB（L3 边缘）→ 750KB（驻 L2）；纯 count 场景 popcount
/// 免行遍历。位序 little-endian：行 i = words[i/64] 的第 (i%64) 位。
pub(crate) struct LiveBits {
    words: Vec<u64>,
}

impl LiveBits {
    fn ones(n: usize) -> Self {
        let nwords = n.div_ceil(64);
        let mut words = vec![u64::MAX; nwords];
        if n % 64 != 0 {
            words[nwords - 1] = (1u64 << (n % 64)) - 1;
        }
        Self { words }
    }

    #[inline]
    pub(crate) fn get(&self, i: usize) -> bool {
        self.words[i / 64] & (1u64 << (i % 64)) != 0
    }

    #[inline]
    pub(crate) fn clear(&mut self, i: usize) {
        self.words[i / 64] &= !(1u64 << (i % 64));
    }

    pub(crate) fn count_ones(&self) -> u64 {
        self.words.iter().map(|w| w.count_ones() as u64).sum()
    }
}

/// 行级 live 位集：逐列原生求值（值零装箱——typed 载体直读）
pub(crate) fn eval_live_mask(chunk: &ColumnarChunk, preds: &HashMap<String, ColPredicate>) -> LiveBits {
    let n = chunk.num_rows();
    let mut live = LiveBits::ones(n);
    for (col_name, pred) in preds {
        let Some(ci) = chunk.field_names.iter().position(|f| f == col_name) else {
            continue; // 列不在 chunk = 无该谓词信息，放行（上层 schema 校验兜底）
        };
        let col = &chunk.columns[ci];
        // 二十一期：位字级向量化——I64 typed 列 + 单 Num 界算子走 wordwise
        //（64 行字批量判定，整字已死短路 + nulls 一趟判零）；其余形态保持
        // 十五期逐行（双算子逐行路径一次列遍历内联完成，wordwise 反慢——
        // Q6 实测 +21% 教训）。NULL 语义不变：不放行。
        if let NumColView::I64(vals, nulls) = NumColView::new(col)
            && pred.ops.len() == 1
            && matches!(pred.ops.first().map(|(_, b)| b), Some(CmpVal::Num(_)))
        {
            eval_i64_wordwise(vals, nulls, &pred.ops, &mut live);
        } else {
            eval_col_rowwise(col, n, &pred.ops, &mut live);
        }
    }
    live
}

/// 二十一期：I64 typed 列的位字批量谓词（每 64 行一个 u64 keep 字）。
/// 调用点已保证：单算子 + Num 界（不满足在 eval_live_mask 落逐行）。
/// nulls 一趟判零快路径：稳定大表无 NULL 是常态，免逐行 null 检查。
pub(crate) fn eval_i64_wordwise(
    vals: &[i64],
    nulls: &[bool],
    ops: &[(CmpOp, CmpVal)],
    live: &mut LiveBits,
) {
    let n = vals.len();
    let (op, bound) = match ops.first() {
        Some((op, CmpVal::Num(b))) => (*op, *b as i64),
        _ => return,
    };
    let no_nulls = !nulls[..n.min(nulls.len())].iter().any(|&x| x);
    for (w, word) in live.words.iter_mut().enumerate() {
        if *word == 0 {
            continue; // 整字已死
        }
        let base = w * 64;
        let mut keep: u64 = 0;
        for j in 0..64 {
            let i = base + j;
            if i >= n {
                break;
            }
            if !no_nulls && nulls[i] {
                continue; // NULL 不放行
            }
            if cmp_i64_pass(vals[i], (op, bound)) {
                keep |= 1u64 << j;
            }
        }
        *word &= keep;
    }
}

#[inline]
fn cmp_i64_pass(v: i64, (op, bound): (CmpOp, i64)) -> bool {
    cmp_pass(op, Some(v.cmp(&bound)))
}

/// 十五期逐行路径（原 eval_live_mask 内联体抽出；Str/Fallback/Dec 等走此）
pub(crate) fn eval_col_rowwise(col: &ChunkColumn, n: usize, ops: &[(CmpOp, CmpVal)], live: &mut LiveBits) {
    let num_view = NumColView::new(col);
    let str_view = StrColView::new(col);
    let is_num_typed = !matches!(num_view, NumColView::Fallback(_));
    let is_str_typed = !matches!(str_view, StrColView::Fallback(_));
    for i in 0..n {
        if !live.get(i) {
            continue; // 已死行短路：后续列不再求值（选择性谓词主收益）
        }
        let keep = if is_num_typed {
            num_view.eval_pred(i, ops)
        } else if is_str_typed {
            match str_view.try_at(i) {
                Some(Some(s)) => ops
                    .iter()
                    .all(|(op, bound)| cmp_pass(*op, cmp_ord_str(s, bound))),
                Some(None) => false, // NULL 不放行
                None => unreachable!("is_str_typed 已排除 Fallback"),
            }
        } else {
            // Fallback：原装箱路径（行为等价）
            let cv = col.get_compact(i);
            match cmp_val_of(&cv) {
                Some(v) => pred_ops_pass(ops, &v),
                None => false,
            }
        };
        if !keep {
            live.clear(i);
        }
    }
}

/// ops 全过判定（eval_col_rowwise 从 ColPredicate 借出 ops 后的等价出口）
#[inline]
pub(crate) fn pred_ops_pass(ops: &[(CmpOp, CmpVal)], v: &CmpVal) -> bool {
    ops.iter().all(|(op, bound)| cmp_pass(*op, cmp_ord(v, bound)))
}

/// 数值 f64 出口的谓词求值：bound 为 Dec 时退 raw 精确比较（防 f64 界噪声）
#[inline]
pub(crate) fn cmp_ord_f64(v: f64, bound: &CmpVal) -> Option<std::cmp::Ordering> {
    match bound {
        CmpVal::Num(b) => v.partial_cmp(b),
        CmpVal::Dec(raw, sc) => {
            // v 由 raw/10^sc 浮化而来——同 scale 下 f64 比较在 TPC-H 量级
            // 与 i128 精确比较同序；跨 scale 极端值此处保守走 f64
            let b = *raw as f64 / 10f64.powi(*sc as i32);
            v.partial_cmp(&b)
        }
        CmpVal::Str(_) => None,
    }
}

#[inline]
pub(crate) fn cmp_ord_str(s: &str, bound: &CmpVal) -> Option<std::cmp::Ordering> {
    match bound {
        CmpVal::Str(b) => Some(s.cmp(b.as_str())),
        _ => None,
    }
}

// ── 聚合 ────────────────────────────────────────────────────────────────
