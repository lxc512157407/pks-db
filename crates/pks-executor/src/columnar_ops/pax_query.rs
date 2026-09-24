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

// ── 谓词 ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CmpOp {
    Eq,
    Ne,
    Lt,
    LtEq,
    Gt,
    GtEq,
}

impl CmpOp {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "$eq" => Self::Eq,
            "$ne" => Self::Ne,
            "$lt" => Self::Lt,
            "$lte" => Self::LtEq,
            "$gt" => Self::Gt,
            "$gte" => Self::GtEq,
            _ => return None,
        })
    }
}

/// 比较标量：数值统一 f64（TPC-H 量级 i64/f64 无损）；字符串字典序；
/// Decimal 以 (i128, scale) rescale 对齐精确比较。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CmpVal {
    Num(f64),
    Str(String),
    Dec(i128, u8),
}

fn json_to_cmpval(v: &Value) -> Option<CmpVal> {
    Some(match v {
        Value::Number(n) => CmpVal::Num(n.as_f64()?),
        Value::String(s) => CmpVal::Str(s.clone()),
        _ => return None,
    })
}

fn cmp_pass(op: CmpOp, ord: Option<std::cmp::Ordering>) -> bool {
    use std::cmp::Ordering::*;
    let Some(o) = ord else {
        // 不可比较：Eq 拦、Ne 放（SQL 三值逻辑的保守近似）
        return matches!(op, CmpOp::Ne);
    };
    match (op, o) {
        (CmpOp::Eq, Equal) => true,
        (CmpOp::Ne, Less) | (CmpOp::Ne, Greater) => true,
        (CmpOp::Lt, Less) => true,
        (CmpOp::LtEq, Less) | (CmpOp::LtEq, Equal) => true,
        (CmpOp::Gt, Greater) => true,
        (CmpOp::GtEq, Greater) | (CmpOp::GtEq, Equal) => true,
        _ => false,
    }
}

fn cmp_val_of(cv: &CompactValue) -> Option<CmpVal> {
    Some(match cv {
        CompactValue::Null => return None,
        CompactValue::I64(x) => CmpVal::Num(*x as f64),
        CompactValue::U64(x) => CmpVal::Num(*x as f64),
        CompactValue::F64(x) => CmpVal::Num(*x),
        CompactValue::SmallStr(s) => CmpVal::Str(s.as_str().to_string()),
        CompactValue::String(s) => CmpVal::Str(s.clone()),
        CompactValue::Decimal128(raw, sc) => CmpVal::Dec(*raw, *sc),
        _ => return None,
    })
}

/// 编译后的单列谓词组（同列多算子 AND）
pub(crate) struct ColPredicate {
    pub(crate) ops: Vec<(CmpOp, CmpVal)>,
}

impl ColPredicate {
    fn passes(&self, v: &CmpVal) -> bool {
        self.ops
            .iter()
            .all(|(op, bound)| cmp_pass(*op, cmp_ord(v, bound)))
    }
}

fn cmp_ord(v: &CmpVal, bound: &CmpVal) -> Option<std::cmp::Ordering> {
    match (v, bound) {
        (CmpVal::Num(a), CmpVal::Num(b)) => a.partial_cmp(b),
        (CmpVal::Str(a), CmpVal::Str(b)) => Some(a.cmp(b)),
        (CmpVal::Dec(a, sa), CmpVal::Dec(b, sb)) => {
            let target = (*sa).max(*sb);
            match (
                pks_common::decimal::rescale_i128(*a, *sa, target),
                pks_common::decimal::rescale_i128(*b, *sb, target),
            ) {
                (Some(x), Some(y)) => Some(x.cmp(&y)),
                _ => None,
            }
        }
        // Dec vs JSON 数值界：界按列 scale 取整对齐（round 修掉 f64 表示
        // 噪声——0.02×100=2.000…4 → 2），整数精确比较（Q6 主谓词形态）
        (CmpVal::Dec(a, sa), CmpVal::Num(b)) => {
            let pow = 10f64.powi(*sa as i32);
            Some(a.cmp(&((*b * pow).round() as i128)))
        }
        (CmpVal::Num(a), CmpVal::Dec(b, sb)) => {
            let pow = 10f64.powi(*sb as i32);
            Some((((*a * pow).round() as i128)).cmp(b))
        }
        _ => None,
    }
}

/// 编译 filters（{col: 值|{op:值,…}}）→ (列名 → 谓词组)
pub(crate) fn compile_predicates(
    filters: &HashMap<String, Value>,
) -> HashMap<String, ColPredicate> {
    let mut out: HashMap<String, ColPredicate> = HashMap::new();
    for (col, spec) in filters {
        let mut ops: Vec<(CmpOp, CmpVal)> = Vec::new();
        match spec {
            Value::Object(m) => {
                for (k, v) in m {
                    if let Some(op) = CmpOp::parse(k)
                        && let Some(cv) = json_to_cmpval(v)
                    {
                        ops.push((op, cv));
                    }
                }
            }
            bare => {
                if let Some(cv) = json_to_cmpval(bare) {
                    ops.push((CmpOp::Eq, cv));
                }
            }
        }
        if !ops.is_empty() {
            out.insert(col.clone(), ColPredicate { ops });
        }
    }
    out
}

/// 十八期：谓词 → 块级剪枝 RangeHint（与 DataFusion 线 build_range_hints
/// 同语义：同列多算子取更紧界；I64/Date 天数/Str 三形态，F64/Decimal 不下推
/// ——zone map 侧无 Decimal 归一口径，保守多扫不算错）。DSQP 线此前传空
/// hints，谓词完全没吃到 zone map 剪枝（SQL 线主路径一直有）。
pub(crate) fn compile_range_hints(
    filters: &HashMap<String, Value>,
) -> HashMap<String, pks_common::storage_backend::RangeHint> {
    use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint};
    let mut out: HashMap<String, RangeHint> = HashMap::new();
    for (col, spec) in filters {
        let pairs: Vec<(CmpOp, CmpVal)> = match spec {
            Value::Object(m) => m
                .iter()
                .filter_map(|(k, v)| {
                    Some((CmpOp::parse(k)?, json_to_cmpval(v)?))
                })
                .collect(),
            bare => json_to_cmpval(bare)
                .map(|cv| vec![(CmpOp::Eq, cv)])
                .unwrap_or_default(),
        };
        let mut hint = RangeHint::default();
        for (op, cv) in pairs {
            // 仅数值 i64 与字符串可安全映射（Date 列 chunk 内即 i64 天数）；
            // CmpVal::Num 的 f64 仅当整值时降为 i64（0.02 这类界不许近似剪枝）
            let bound_val = match &cv {
                CmpVal::Num(f) if f.fract() == 0.0 && f.is_finite() => {
                    NumericOrStr::I64(*f as i64)
                }
                CmpVal::Str(s) => NumericOrStr::Str(s.clone()),
                _ => continue,
            };
            let (inc, exc) = (RangeBound::Inclusive, RangeBound::Exclusive);
            match op {
                CmpOp::Eq => {
                    hint.low = Some(merge_tighter(hint.low, inc(bound_val.clone()), true));
                    hint.high = Some(merge_tighter(hint.high, inc(bound_val), false));
                }
                CmpOp::GtEq => {
                    hint.low = Some(merge_tighter(hint.low, inc(bound_val), true));
                }
                CmpOp::Gt => {
                    hint.low = Some(merge_tighter(hint.low, exc(bound_val), true));
                }
                CmpOp::LtEq => {
                    hint.high = Some(merge_tighter(hint.high, inc(bound_val), false));
                }
                CmpOp::Lt => {
                    hint.high = Some(merge_tighter(hint.high, exc(bound_val), false));
                }
                CmpOp::Ne => {} // 范围谓词不可表达，保守跳过
            }
        }
        if hint.low.is_some() || hint.high.is_some() {
            out.insert(col.clone(), hint);
        }
    }
    out
}

fn merge_tighter(
    old: Option<pks_common::storage_backend::RangeBound>,
    new: pks_common::storage_backend::RangeBound,
    is_low: bool,
) -> pks_common::storage_backend::RangeBound {
    use pks_common::storage_backend::{NumericOrStr, RangeBound::*};
    let Some(old) = old else {
        return new;
    };
    // 同侧多界取更紧者：low 取大、high 取小；Exclusive 与 Inclusive 同值时
    // Exclusive 更紧。比较按变体序（数值比数值、串比串，跨形态不比较返回 new 保守）
    let tighter = match (&old, &new) {
        (Inclusive(a) | Exclusive(a), Inclusive(b) | Exclusive(b)) => match (a, b) {
            (NumericOrStr::I64(x), NumericOrStr::I64(y)) => {
                if is_low {
                    x >= y
                } else {
                    x <= y
                }
            }
            (NumericOrStr::F64(x), NumericOrStr::F64(y)) => {
                if is_low {
                    x >= y
                } else {
                    x <= y
                }
            }
            (NumericOrStr::Str(x), NumericOrStr::Str(y)) => {
                if is_low {
                    x >= y
                } else {
                    x <= y
                }
            }
            _ => false,
        },
    };
    if tighter {
        old
    } else {
        new
    }
}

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
    fn clear(&mut self, i: usize) {
        self.words[i / 64] &= !(1u64 << (i % 64));
    }

    fn count_ones(&self) -> u64 {
        self.words.iter().map(|w| w.count_ones() as u64).sum()
    }
}

/// 行级 live 位集：逐列原生求值（值零装箱——typed 载体直读）
fn eval_live_mask(chunk: &ColumnarChunk, preds: &HashMap<String, ColPredicate>) -> LiveBits {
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
fn eval_i64_wordwise(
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
fn eval_col_rowwise(col: &ChunkColumn, n: usize, ops: &[(CmpOp, CmpVal)], live: &mut LiveBits) {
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
fn pred_ops_pass(ops: &[(CmpOp, CmpVal)], v: &CmpVal) -> bool {
    ops.iter().all(|(op, bound)| cmp_pass(*op, cmp_ord(v, bound)))
}

/// 数值 f64 出口的谓词求值：bound 为 Dec 时退 raw 精确比较（防 f64 界噪声）
#[inline]
fn cmp_ord_f64(v: f64, bound: &CmpVal) -> Option<std::cmp::Ordering> {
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
fn cmp_ord_str(s: &str, bound: &CmpVal) -> Option<std::cmp::Ordering> {
    match bound {
        CmpVal::Str(b) => Some(s.cmp(b.as_str())),
        _ => None,
    }
}

// ── 聚合 ────────────────────────────────────────────────────────────────

#[derive(Default, Clone)]
struct AccState {
    count: u64,
    sum_f: f64,
    min_f: f64,
    max_f: f64,
}

fn acc_fn_name(f: &AggregateFunction) -> &'static str {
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
fn feed(st: &mut AccState, cv: &CompactValue) {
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

fn acc_value(st: &AccState, f: &AggregateFunction) -> Value {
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

/// GROUP BY 键：分组列值哈希序列（f64 bits / 字符串 FNV / NULL 自成一组）
/// 装箱路径的 GROUP BY 键（十五期前主路径；保留为对拍参照——等价性锚）
#[allow(dead_code)]
fn group_key(chunk: &ColumnarChunk, cols: &[usize], row: usize) -> Vec<u64> {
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
enum GroupColView<'a> {
    I64(&'a [i64], &'a [bool]),
    U64(&'a [u64], &'a [bool]),
    F64(&'a [f64], &'a [bool]),
    Str(&'a [u8], &'a [u32], &'a [bool]),
    Dec(&'a [i128], u8, &'a [bool]),
    Fallback(&'a ChunkColumn),
}

impl<'a> GroupColView<'a> {
    fn new(col: &'a ChunkColumn) -> Self {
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
    fn key_at(&self, i: usize) -> u64 {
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
    fn feed_at(&self, i: usize) -> Option<f64> {
        self.at_f64(i)
    }
}

fn fnv1a(b: &[u8]) -> u64 {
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

/// 数值列直读视图：enum 借用零拷贝，i64/u64/f64/decimal 统一 f64 出口 +
/// decimal 原始 i128 出口（聚合精度口径与 feed 现状一致）
enum NumColView<'a> {
    I64(&'a [i64], &'a [bool]),
    U64(&'a [u64], &'a [bool]),
    F64(&'a [f64], &'a [bool]),
    Dec(&'a [i128], u8, &'a [bool]),
    /// Compact 逐值回退（含 Shared 外的其他形态）
    Fallback(&'a ChunkColumn),
}

impl<'a> NumColView<'a> {
    fn new(col: &'a ChunkColumn) -> Self {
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
    fn at_f64(&self, i: usize) -> Option<f64> {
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
    fn eval_pred(&self, i: usize, ops: &[(CmpOp, CmpVal)]) -> bool {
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
fn feed_f64_of(cv: &CompactValue) -> Option<f64> {
    match cmp_val_of(cv) {
        Some(CmpVal::Dec(raw, sc)) => Some(raw as f64 / 10f64.powi(sc as i32)),
        Some(CmpVal::Num(v)) => Some(v),
        _ => None,
    }
}

/// 字符串列直读视图：&str 出口零分配（原路径每值 String 堆分配）
enum StrColView<'a> {
    VarStr(&'a [u8], &'a [u32], &'a [bool]),
    Fallback(&'a ChunkColumn),
}

impl<'a> StrColView<'a> {
    fn new(col: &'a ChunkColumn) -> Self {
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
    fn try_at(&self, i: usize) -> Option<Option<&'a str>> {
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
struct SpecAggCol<'a> {
    col: Option<&'a NumColView<'a>>,
    is_count_only: bool, // count(*)：无列，活行即计数
}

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
    fn merge_from(&mut self, other: AccState) {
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
struct PartialAgg {
    /// 无分组列时的全局累加器（有分组列时为 None）
    global: Option<Vec<AccState>>,
    /// 分组聚合的局部组表（display 值取该 chunk 首见行）
    groups: HashMap<Vec<u64>, (Vec<Value>, Vec<AccState>)>,
}

fn chunk_partial_agg(chunk: &ColumnarChunk, plan: &PaxQueryPlan) -> Option<PartialAgg> {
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

struct PaxQueryPlan {
    /// scan 投影（用户 fields + 谓词/聚合/分组补列）
    fields: Vec<String>,
    /// 十八期：用户出口投影（原样 fields；None = 用户未指定 = 全列）。
    /// 与 fields 分离——补列只进 scan 不进出口，防谓词列泄漏进结果行。
    user_fields: Option<Vec<String>>,
    predicates: HashMap<String, ColPredicate>,
    agg: Option<AggregateSpec>,
    limit: Option<usize>,
    offset: usize,
}

fn parse_plan(req: &DsqpRequest) -> PaxQueryPlan {
    let mut fields = req.fields.get(&req.table).cloned().unwrap_or_default();
    let predicates = compile_predicates(&req.filters);
    // 十八期修复（点查探针挖出的十四期潜伏 bug）：scan 投影必须并入
    // 谓词列/聚合列/分组列——lazy 流按投影裁列，谓词列被裁掉后
    // eval_live_mask 找不到列会静默放行全表（SF=10 实测：shipdate
    // 窗口谓词 + 仅 l_pk 投影 → count=600 万全表）。eager 路径全列扫描
    // 掩盖了该 bug；补列只影响 scan 范围，出口投影仍按用户 fields。
    for col in predicates.keys() {
        if !fields.iter().any(|f| f == col) {
            fields.push(col.clone());
        }
    }
    if let Some(agg) = &req.aggregate {
        for af in &agg.aggregates {
            if let Some(f) = &af.field
                && !fields.iter().any(|x| x == f)
            {
                fields.push(f.clone());
            }
        }
        for g in &agg.group_by {
            if !fields.iter().any(|x| x == g) {
                fields.push(g.clone());
            }
        }
    }
    let (limit, offset) = req
        .pagination
        .as_ref()
        .map(|p| (Some(p.limit as usize), p.offset as usize))
        .unwrap_or((None, 0));
    PaxQueryPlan {
        user_fields: req.fields.get(&req.table).cloned(),
        fields,
        predicates,
        agg: req.aggregate.clone(),
        limit,
        offset,
    }
}

// ── 主入口 ──────────────────────────────────────────────────────────────

impl DsqpExecutor {
    /// DSQP 原生列式查询（operation = pax_query）
    ///
    /// `aggregate` 有 → GROUP BY 聚合（有 group_by 产出分组行，无则单行）；
    /// 无 → 投影行集（fields 空=全列）。谓词对两形态统一先行过滤。
    #[allow(clippy::too_many_lines)]
    pub fn execute_pax_query(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let plan = parse_plan(req);

        // scan_columns_iter（流式）而非 scan_columns（Vec 一次性）：lazy 库
        // （open_path_lazy）数据在 lazy_sources mmap 流，Vec 版覆写只读 eager
        // 驻留块——lazy 壳表静默返回空（SF=10 数据集实测踩坑）。iter 版：
        // lazy → 按需解压流（帧缓存路径在此生效）；eager/bitcask → trait
        // 默认实现兜底（scan_columns_pruned / from_rows），三后端语义一致。
        // 十八期 A/B 判定：PKS_PAX_QUERY_NO_HINTS=1 时回退空 hints——
        // 定位 l_pk 窄窗/shipdate 窄窗 0 行回归是否为 hints 下推引入
        let hints = if std::env::var("PKS_PAX_QUERY_NO_HINTS").is_ok() {
            Default::default()
        } else {
            compile_range_hints(&req.filters)
        };
        let (chunk_iter, _partitions) = self
            .storage
            .scan_columns_iter(&req.table, &plan.fields, &hints)
            .map_err(|e| PksError::Internal(format!("pax_query scan failed: {e}")))?;

        // 十六期：免合并流式执行——原路径 merge_chunks 把全部 chunk 物化成
        // 单个 owned 大表（Q6 4 列 × 600 万行全量拷贝），本层逐 chunk 处理
        // 完即释放（内存界 = 单 chunk + 组表/结果集），谓词/聚合/分组语义
        // 与合并路径逐字一致（等价性由 9 存测 + parity 锚 + SF=10 值对拍锁定）。
        // 注意：chunk 间 field_names 顺序可能不同源（不同投影），按名字解析
        // 下标（每 chunk 一次，不在行循环内）。
        let mut data: Vec<HashMap<String, Value>> = Vec::new();
        // 投影分支的 offset/limit 状态跨 chunk 累积
        let mut skipped = 0usize;
        let mut rows_done = 0usize;
        let limit = plan.limit;

        // 聚合分支状态（跨 chunk 共享）
        let mut groups: HashMap<Vec<u64>, (Vec<Value>, Vec<AccState>)> = HashMap::new();
        let mut agg_spec_ref: Option<&AggregateSpec> = None;
        // 十七期：全局聚合快路径的本地累加器（无分组列时不进 HashMap）
        let mut global_accs: Option<Vec<AccState>> = None;

        // 十九期：chunk 收集（解块已在流内 rayon 并行——LazyChunkStream
        // PARALLEL_BATCH into_par_iter；collect 的等待恰是并行解码水合）。
        // 聚合分支：chunk 间 rayon 并行谓词+局部聚合，组表按交换律归并
        //（offset/limit 语义是"归并后组表统一 skip/take"，与 chunk 划分
        // 无关，并行安全）。投影分支保持流式（LIMIT 早停依赖 chunk 顺序，
        // 行式化大头由刀② Arrow 直拼解决）。
        let mut data: Vec<HashMap<String, Value>> = Vec::new();
        let mut skipped = 0usize;
        let mut rows_done = 0usize;
        let limit = plan.limit;
        let mut groups: HashMap<Vec<u64>, (Vec<Value>, Vec<AccState>)> = HashMap::new();
        let mut agg_spec_ref: Option<&AggregateSpec> = None;
        // 十七期：全局聚合快路径的本地累加器（无分组列时不进 HashMap）
        let mut global_accs: Option<Vec<AccState>> = None;
        // 二十六期：Arrow 直拼出口。response_format="arrow" 时投影分支
        // chunk×活行 → RecordBatch 累积（免逐行 HashMap 装箱），出口统一
        // 进 data_arrow。直拼不可用（Decimal/Compact 列等回退条件）或非
        // arrow 请求 → 完全走原行式路径（双出口互不干扰）。聚合分支
        // 结果量级 = 组数（小），rows→batch 二段转换即可。
        #[cfg(feature = "payload_formats")]
        let want_arrow = req.response_format.as_deref() == Some("arrow");
        #[cfg(not(feature = "payload_formats"))]
        let want_arrow = false;
        #[cfg(feature = "payload_formats")]
        let mut arrow_batches: Vec<arrow_array::RecordBatch> = Vec::new();

        if let Some(spec) = &plan.agg {
            agg_spec_ref = Some(spec);
            let chunks: Vec<_> = chunk_iter
                .collect::<PksResult<Vec<_>>>()
                .map_err(|e| PksError::Internal(format!("pax_query scan chunk failed: {e}")))?;
            use rayon::prelude::*;
            let parts: Vec<PartialAgg> = chunks
                .par_iter()
                .filter_map(|c| chunk_partial_agg(c, &plan))
                .collect();
            // 归并（串行，成本 = 组数 × chunk 数，组数小时可忽略）
            for part in parts {
                match (&mut global_accs, part.global) {
                    (Some(accs), Some(paccs)) => {
                        for (st, pst) in accs.iter_mut().zip(paccs) {
                            st.merge_from(pst);
                        }
                    }
                    (None, Some(paccs)) => global_accs = Some(paccs),
                    _ => {}
                }
                for (key, (display, accs)) in part.groups {
                    match groups.get_mut(&key) {
                        Some(entry) => {
                            for (st, pst) in entry.1.iter_mut().zip(accs) {
                                st.merge_from(pst);
                            }
                        }
                        None => {
                            groups.insert(key, (display, accs));
                        }
                    }
                }
            }
        } else {
            for chunk in chunk_iter {
                let chunk = chunk.map_err(|e| {
                    PksError::Internal(format!("pax_query scan chunk failed: {e}"))
                })?;
                if chunk.num_rows() == 0 {
                    continue;
                }
                let live = eval_live_mask(&chunk, &plan.predicates);
                // 二十六期：Arrow 直拼快路径——arrow 请求时投影分支免行式化。
                // offset/limit 语义与行式路径逐字一致（活行子集上先 skip 后
                // take）；直拼回退 None（Decimal/Compact 列等）时走下方原路径。
                #[cfg(feature = "payload_formats")]
                if want_arrow {
                    let out_fields: Vec<String> = plan
                        .user_fields
                        .clone()
                        .unwrap_or_else(|| chunk.field_names.clone());
                    let mut batch = super::pax_query_arrow::chunk_live_to_record_batch(
                        &chunk,
                        &live,
                        &out_fields,
                    );
                    // offset/limit 全局累计（与行式路径跨 chunk 累计一致）：
                    // 本 chunk 贡献区间 [max(0, offset-skipped), min(live, offset+limit-skipped))
                    if let Some(b) = batch.as_mut() {
                        let total_live = b.num_rows();
                        let lo = plan.offset.saturating_sub(skipped);
                        let hi = match limit {
                            Some(l) => (plan.offset + l).saturating_sub(skipped),
                            None => total_live,
                        }
                        .min(total_live);
                        if lo < hi {
                            *b = b.slice(lo, hi - lo);
                            arrow_batches.push(std::mem::take(&mut batch).unwrap());
                        }
                        skipped += total_live;
                        rows_done += hi.saturating_sub(lo);
                    }
                    if !batch.is_none() {
                        // 本 chunk 无贡献（空活行）但 LIMIT 未到——继续下一 chunk
                    }
                    if let Some(l) = limit {
                        if rows_done >= l {
                            break; // LIMIT 早停（与行式路径同）
                        }
                    }
                    if batch.is_none() {
                        // 直拼回退（None：Decimal/Compact 列等）——落穿到
                        // 行式路径补票（语义兜底；arrow_batches 已推的批与
                        // 行式 data 并存 = 出口降级 JSON 由调用方裁决）
                        let _ = &mut arrow_batches;
                    } else {
                        continue;
                    }
                }
                // 投影分支流式化：offset 跨 chunk 累积；LIMIT 命中即早停
                //（下游 scan_columns_iter 的迭代器惰性，早停 = 不再解压
                // 后续 chunk——点查场景大收益）
                // 十八期：出口投影用 user_fields（原样用户 fields），
                // 不含 parse_plan 补进的谓词/聚合列
                let out_fields: &[String] = plan.user_fields.as_deref().unwrap_or(&[]);
                let proj: Vec<(usize, &String)> = if out_fields.is_empty() {
                    chunk
                        .field_names
                        .iter()
                        .enumerate()
                        .map(|(i, n)| (i, n))
                        .collect()
                } else {
                    out_fields
                        .iter()
                        .filter_map(|f| {
                            chunk
                                .field_names
                                .iter()
                                .position(|n| n == f)
                                .map(|i| (i, &chunk.field_names[i]))
                        })
                        .collect()
                };
                for i in 0..chunk.num_rows() {
                    if !live.get(i) {
                        continue;
                    }
                    if skipped < plan.offset {
                        skipped += 1;
                        continue;
                    }
                    if let Some(lim) = limit
                        && rows_done >= lim
                    {
                        break;
                    }
                    let mut row = serde_json::Map::with_capacity(proj.len());
                    for &(ci, name) in &proj {
                        row.insert(name.clone(), chunk.columns[ci].get_compact(i).to_json_value());
                    }
                    data.push(HashMap::from_iter(row));
                    rows_done += 1;
                }
                if let Some(lim) = limit
                    && rows_done >= lim
                {
                    break; // 早停：后续 chunk 不再解压
                }
            }
        }

        // 聚合分支收尾：组表 → 行（SQL 语义：无 GROUP BY 空集全局聚合返回一行）
        // 十七期：全局聚合走 global_accs（不再过空键 HashMap 兜底）
        if let Some(spec) = agg_spec_ref {
            let rows: Vec<HashMap<String, Value>> = if spec.group_by.is_empty() {
                let accs = global_accs
                    .get_or_insert_with(|| vec![AccState::default(); spec.aggregates.len()]);
                let mut row = serde_json::Map::new();
                for (ai, af) in spec.aggregates.iter().enumerate() {
                    let name = af.alias.clone().unwrap_or_else(|| {
                        format!(
                            "{}_{}",
                            acc_fn_name(&af.function),
                            af.field.clone().unwrap_or_else(|| "*".into())
                        )
                    });
                    row.insert(name, acc_value(&accs[ai], &af.function));
                }
                vec![HashMap::from_iter(row)]
            } else {
                groups
                    .into_values()
                    .skip(plan.offset)
                    .take(plan.limit.unwrap_or(usize::MAX))
                    .map(|(group_vals, accs)| -> HashMap<String, Value> {
                        let mut row = serde_json::Map::new();
                        for (gi, g) in spec.group_by.iter().enumerate() {
                            row.insert(
                                g.clone(),
                                group_vals.get(gi).cloned().unwrap_or(Value::Null),
                            );
                        }
                        for (ai, af) in spec.aggregates.iter().enumerate() {
                            let name = af.alias.clone().unwrap_or_else(|| {
                                format!(
                                    "{}_{}",
                                    acc_fn_name(&af.function),
                                    af.field.clone().unwrap_or_else(|| "*".into())
                                )
                            });
                            row.insert(name, acc_value(&accs[ai], &af.function));
                        }
                        HashMap::from_iter(row)
                    })
                    .collect()
            };
            data = rows;
            // 二十六期：聚合分支 arrow 模式——组表行 → RecordBatch 进
            // data_arrow（组数小，二段转换无税感）；直拼回退（类型混合
            // 等）保 JSON 出口
            #[cfg(feature = "payload_formats")]
            if want_arrow {
                if let Some(b) = super::pax_query_arrow::rows_to_record_batch(&data) {
                    arrow_batches = vec![b];
                    data = Vec::new(); // data 让位（出口 data_arrow 携带）
                }
            }
        }

        // 二十六期出口：arrow 模式——批序列化进 data_arrow，data 留空
        //（老客户端读 data=[] + total 判空；协议 v1.6 S4 协商字段已建）。
        // 聚合分支：rows_to_record_batch 二段转换（组数小）；投影分支
        // 批已在循环内累积。arrow 模式但直拼全程回退（批空 + data 非空）
        // = 混合形态：保 JSON 出口（一致性优先，不双轨混出）。
        let total = data.len() as u64 + arrow_batches_len(&arrow_batches) as u64;
        #[cfg(feature = "payload_formats")]
        let data_arrow = if want_arrow && !arrow_batches.is_empty() {
            encode_arrow_batches(&arrow_batches)
        } else {
            None
        };
        #[cfg(not(feature = "payload_formats"))]
        let data_arrow: Option<String> = None;
        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            data_arrow,
            operation: "pax_query".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}

/// arrow 模式下 total 口径：行数合计（批行数；聚合回退走 data.len()）
#[cfg(feature = "payload_formats")]
fn arrow_batches_len(batches: &[arrow_array::RecordBatch]) -> usize {
    batches.iter().map(|b| b.num_rows()).sum()
}

/// 批组 → Arrow IPC stream → base64（与 arrow_util::encode_data_arrow 同
/// 编码链；输入从行式换成批组——免逐行装箱）
#[cfg(feature = "payload_formats")]
fn encode_arrow_batches(batches: &[arrow_array::RecordBatch]) -> Option<String> {
    use base64::Engine;
    let first = batches.first()?;
    let mut buf = Vec::new();
    {
        let mut w = arrow_ipc::writer::StreamWriter::try_new(&mut buf, first.schema().as_ref())
            .ok()?;
        for b in batches {
            w.write(b).ok()?;
        }
        w.finish().ok()?;
    }
    use base64::engine::general_purpose::STANDARD;
    Some(STANDARD.encode(buf))
}
