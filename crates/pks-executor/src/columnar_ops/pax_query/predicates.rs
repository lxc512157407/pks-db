//! 谓词编译与比较语义（自 pax_query.rs 1:1 下沉）。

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

pub(crate) fn json_to_cmpval(v: &Value) -> Option<CmpVal> {
    Some(match v {
        Value::Number(n) => CmpVal::Num(n.as_f64()?),
        Value::String(s) => CmpVal::Str(s.clone()),
        _ => return None,
    })
}

pub(crate) fn cmp_pass(op: CmpOp, ord: Option<std::cmp::Ordering>) -> bool {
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

pub(crate) fn cmp_val_of(cv: &CompactValue) -> Option<CmpVal> {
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
    pub(crate) fn passes(&self, v: &CmpVal) -> bool {
        self.ops
            .iter()
            .all(|(op, bound)| cmp_pass(*op, cmp_ord(v, bound)))
    }
}

pub(crate) fn cmp_ord(v: &CmpVal, bound: &CmpVal) -> Option<std::cmp::Ordering> {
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
