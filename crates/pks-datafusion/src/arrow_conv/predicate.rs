use super::*;
use crate::storage::pks_backend::{ColumnarChunk, CompactValue, NullMask};
use std::collections::HashMap;
/// 下推谓词（列 op 标量常量；AND 语义）。DataFusion FilterExec 保留兜底
/// （provider 声明 Inexact），此处过滤是精确的——重复过滤幂等，多扫不算错。
#[derive(Debug, Clone)]
pub struct ScanPredicate {
    /// chunk.field_names 中的列名
    pub column: String,
    pub op: PredicateOp,
    /// 值以 f64/i64/bool/str 统一承载（I64/F64 列互比走 f64 域，列类型与
    /// 字面量类型不匹配时该谓词不参与（build 时已按 FieldType 预筛））
    pub value: PredValue,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PredicateOp {
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
}

#[derive(Debug, Clone)]
pub enum PredValue {
    F64(f64),
    I64(i64),
    Bool(bool),
    Str(String),
}

/// 对一个 chunk 应用全部谓词，返回存活行下标（不满足任一谓词的行被裁掉）。
///
/// 谓词列缺列 / 类型不可比 → 整 chunk 放行（保守多扫不算错，FilterExec
/// 兜底）。null 行不满足任何比较谓词（与 SQL 三值逻辑一致：NULL 比较
/// 结果 UNKNOWN → FilterExec 剔除；此处提前剔除等价）。
/// 复杂度来自谓词 × 列类型的逐组合判定（比较分发热路径）。
#[allow(clippy::cognitive_complexity)]
#[allow(clippy::indexing_slicing)]
pub fn chunk_live_rows(
    chunk: &crate::storage::pks_backend::ColumnarChunk,
    preds: &[ScanPredicate],
) -> Option<Vec<usize>> {
    use crate::storage::pks_backend::ChunkColumn;
    if preds.is_empty() {
        return None; // 无谓词：调用方直通
    }
    let n = chunk.num_rows();
    let mut live: Vec<bool> = vec![true; n];
    for p in preds {
        let col_idx = chunk.field_names.iter().position(|nm| *nm == p.column)?;
        let col = chunk.columns.get(col_idx)?;
        match col {
            ChunkColumn::I64 { values, nulls } => {
                let (rv, is_int) = match &p.value {
                    PredValue::I64(v) => (*v as f64, true),
                    PredValue::F64(v) => (*v, false),
                    _ => return None, // 字符串/bool 对数值列：不可比，放行整 chunk
                };
                let _ = is_int;
                for i in 0..n {
                    if live.get(i).copied().unwrap_or(false)
                        && !nulls.get(i).copied().unwrap_or(true)
                        && !cmp_f64(values.get(i).copied().unwrap_or_default() as f64, rv, p.op)
                    {
                        live[i] = false;
                    }
                }
            }
            ChunkColumn::SharedI64 { values, nulls } => {
                let rv = match &p.value {
                    PredValue::I64(v) => *v as f64,
                    PredValue::F64(v) => *v,
                    _ => return None,
                };
                for i in 0..n {
                    if live.get(i).copied().unwrap_or(false)
                        && !nulls.get(i).copied().unwrap_or(true)
                        && !cmp_f64(values.get(i).copied().unwrap_or_default() as f64, rv, p.op)
                    {
                        live[i] = false;
                    }
                }
            }
            ChunkColumn::F64 { values, nulls } => {
                let rv = match &p.value {
                    PredValue::I64(v) => *v as f64,
                    PredValue::F64(v) => *v,
                    _ => return None,
                };
                for i in 0..n {
                    if live.get(i).copied().unwrap_or(false)
                        && !nulls.get(i).copied().unwrap_or(true)
                        && !cmp_f64(values.get(i).copied().unwrap_or_default(), rv, p.op)
                    {
                        live[i] = false;
                    }
                }
            }
            ChunkColumn::SharedF64 { values, nulls } => {
                let rv = match &p.value {
                    PredValue::I64(v) => *v as f64,
                    PredValue::F64(v) => *v,
                    _ => return None,
                };
                for i in 0..n {
                    if live.get(i).copied().unwrap_or(false)
                        && !nulls.get(i).copied().unwrap_or(true)
                        && !cmp_f64(values.get(i).copied().unwrap_or_default(), rv, p.op)
                    {
                        live[i] = false;
                    }
                }
            }
            ChunkColumn::VarStr { bytes, offsets, nulls } => {
                // 字符串列只支持 Eq/NotEq（范围取段成本高，交 FilterExec）
                if !matches!(p.op, PredicateOp::Eq | PredicateOp::NotEq) {
                    return None;
                }
                let sv = match &p.value {
                    PredValue::Str(s) => s.as_bytes(),
                    _ => return None,
                };
                for i in 0..n {
                    if !live.get(i).copied().unwrap_or(false) {
                        continue;
                    }
                    if nulls.get(i).copied().unwrap_or(true) {
                        live[i] = false;
                        continue;
                    }
                    let (s, e) = (
                        offsets.get(i).copied().unwrap_or(0) as usize,
                        offsets.get(i + 1).copied().unwrap_or(0) as usize,
                    );
                    let hit = bytes.get(s..e).map(|seg| seg == sv).unwrap_or(false);
                    if (p.op == PredicateOp::Eq) != hit {
                        live[i] = false;
                    }
                }
            }
            ChunkColumn::SharedVarStr { buf, nulls } => {
                if !matches!(p.op, PredicateOp::Eq | PredicateOp::NotEq) {
                    return None;
                }
                let sv = match &p.value {
                    PredValue::Str(s) => s.as_bytes(),
                    _ => return None,
                };
                let bytes = buf.raw_bytes();
                let offs = buf.offsets();
                for i in 0..n {
                    if !live.get(i).copied().unwrap_or(false) {
                        continue;
                    }
                    if nulls.get(i).copied().unwrap_or(true) {
                        live[i] = false;
                        continue;
                    }
                    let (s, e) = (
                        offs.get(i).copied().unwrap_or(0) as usize,
                        offs.get(i + 1).copied().unwrap_or(0) as usize,
                    );
                    let hit = bytes.get(s..e).map(|seg| seg == sv).unwrap_or(false);
                    if (p.op == PredicateOp::Eq) != hit {
                        live[i] = false;
                    }
                }
            }
            // 其余变体（Bool/Decimal/Compact…）：不在本刀覆盖面，整 chunk
            // 放行交 FilterExec（保守多扫不算错）
            _ => return None,
        }
    }
    Some((0..n).filter(|&i| live.get(i).copied().unwrap_or(true)).collect())
}

#[inline]
pub(super) fn cmp_f64(a: f64, b: f64, op: PredicateOp) -> bool {
    match op {
        PredicateOp::Eq => a == b,
        PredicateOp::NotEq => a != b,
        PredicateOp::Lt => a < b,
        PredicateOp::LtEq => a <= b,
        PredicateOp::Gt => a > b,
        PredicateOp::GtEq => a >= b,
    }
}

/// 按存活下标裁剪 chunk（行子集重组：values/nulls/keys 同步裁）。
/// 借用输入返回新 chunk（调用侧保留原 chunk 兜底）。None = 裁剪不可行
/// （变体不在覆盖面），调用方直通原 chunk（FilterExec 保底）。
pub fn prune_chunk_by_rows(
    chunk: &crate::storage::pks_backend::ColumnarChunk,
    live: &[usize],
) -> Option<crate::storage::pks_backend::ColumnarChunk> {
    use crate::storage::pks_backend::ChunkColumn;
    if live.is_empty() {
        // 全裁：0 行 chunk（列结构保留，field_names 不变）
        return Some(crate::storage::pks_backend::ColumnarChunk {
            keys: Vec::new(),
            columns: chunk
                .columns
                .iter()
                .map(|c| match c {
                    ChunkColumn::I64 { .. } => Some(ChunkColumn::I64 {
                        values: Vec::new(),
                        nulls: NullMask::default(),
                    }),
                    ChunkColumn::F64 { .. } => Some(ChunkColumn::F64 {
                        values: Vec::new(),
                        nulls: NullMask::default(),
                    }),
                    _ => None, // 变体面按需扩
                })
                .collect::<Option<Vec<_>>>()?,
            field_names: chunk.field_names.clone(),
        });
    }
    let keys: Vec<i64> = live.iter().map(|&i| chunk.keys.get(i).copied().unwrap_or_default()).collect();
    let mut columns = Vec::with_capacity(chunk.columns.len());
    for col in &chunk.columns {
        columns.push(match col {
            ChunkColumn::I64 { values, nulls } => ChunkColumn::I64 {
                values: live.iter().map(|&i| values.get(i).copied().unwrap_or_default()).collect(),
                nulls: NullMask::new(live.iter().map(|&i| nulls.get(i).copied().unwrap_or(true)).collect()),
            },
            ChunkColumn::SharedI64 { values, nulls } => ChunkColumn::I64 {
                values: live.iter().map(|&i| values.get(i).copied().unwrap_or_default()).collect(),
                nulls: NullMask::new(live.iter().map(|&i| nulls.get(i).copied().unwrap_or(true)).collect()),
            },
            ChunkColumn::F64 { values, nulls } => ChunkColumn::F64 {
                values: live.iter().map(|&i| values.get(i).copied().unwrap_or_default()).collect(),
                nulls: NullMask::new(live.iter().map(|&i| nulls.get(i).copied().unwrap_or(true)).collect()),
            },
            ChunkColumn::SharedF64 { values, nulls } => ChunkColumn::F64 {
                values: live.iter().map(|&i| values.get(i).copied().unwrap_or_default()).collect(),
                nulls: NullMask::new(live.iter().map(|&i| nulls.get(i).copied().unwrap_or(true)).collect()),
            },
            // 其余变体：裁剪不可行——调用方退回原 chunk（多扫不算错）
            _ => return None,
        });
    }
    Some(crate::storage::pks_backend::ColumnarChunk {
        keys,
        columns,
        field_names: chunk.field_names.clone(),
    })
}
