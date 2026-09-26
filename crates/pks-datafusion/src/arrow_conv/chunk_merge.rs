use super::*;
use crate::entity::{FieldDef, FieldType};
use crate::storage::pks_backend::decimal::parse_decimal_to_i128;
use crate::storage::pks_backend::{ChunkColumn, ColumnarChunk, CompactValue, NullMask, Row};
use datafusion::arrow::array::ArrayRef;
use datafusion::arrow::datatypes::SchemaRef;
use datafusion::arrow::error::Result as ArrowResult;
use datafusion::arrow::record_batch::RecordBatch;
use std::collections::HashMap;
use std::sync::Arc;
/// `ColumnarChunk`（存储层列直出块）→ `RecordBatch`（P0 改造）。
///
/// 与 `rows_to_record_batch` 等价性：同一 `build_column` 按字段类型构建列，
/// Null 语义一致（`CompactValue::Null` → Arrow null）。
/// 列序对齐：按 `fields`（投影 FieldDef，含类型）顺序取 chunk 中同名列；
/// chunk 中缺失的列输出全 null（与行路径 field_names 缺失语义一致）。
/// 返回 `None` 当且仅当 chunk 行数为 0（DataFusion 空 batch 无意义）。
pub fn columnar_chunk_to_record_batch(
    chunk: &crate::storage::pks_backend::ColumnarChunk,
    fields: &[FieldDef],
) -> ArrowResult<RecordBatch> {
    // chunk.field_names → 列索引（chunk 自身列序与 fields 可能不同）
    let col_index: HashMap<&str, usize> = chunk
        .field_names
        .iter()
        .map(|n| n.as_str())
        .enumerate()
        .map(|(i, n)| (n, i))
        .collect();

    let columns: Vec<ArrayRef> = fields
        .iter()
        .filter(|f| !f.hidden)
        .map(|f| {
            match col_index.get(f.name.as_str()).copied().and_then(|ci| chunk.columns.get(ci)) {
                Some(col) => build_column_from_chunk(&f.field_type, col),
                None => {
                    // chunk 无此列（投影不匹配的兜底）→ 全 null 列
                    let n = chunk.num_rows();
                    let nulls: Vec<Option<&CompactValue>> = vec![None; n];
                    build_column(&f.field_type, &nulls)
                }
            }
        })
        .collect();

    RecordBatch::try_new(fields_to_schema(fields), columns)
}

/// 消费型零拷贝转换：`ColumnarChunk`（所有权移交）→ `RecordBatch`（plan27 W1）。
///
/// 与 [`columnar_chunk_to_record_batch`] 逐值等价（单测对拍保证），区别在列数据走
/// Arrow `Buffer::from_vec` 所有权移交——Vec 的堆分配直接成为 Arrow buffer，
/// 消灭中间 `Vec<Option<T>>` 与二次拷贝：
/// - 数值族（I64/F64/Timestamp）：values 零拷贝移交 + nulls 位打包；
/// - VarStr → StringArray：bytes 缓冲移交 + offsets 单遍 u32→i32（预检整块 UTF-8，
///   无效则该列回落借用版逐值路径，保持"坏值→null"旧语义）；
/// - Bool：一次位打包；
/// - Decimal(VarStr)：单遍切片直解 i128 + 位打包（null/坏 UTF-8/parse 失败均 → null，
///   与借用版一致）。
///
/// 不可移交的组合（Compact 回退列 / FieldType 与 ChunkColumn 类型不匹配 /
/// chunk 缺列）逐列回落 [`build_column_from_chunk`] / [`build_column`] 借用路径。
/// 调用方须在转换后不再使用 chunk（消费语义）；fields 中同名列重复属
/// EntityDef 层已排除的非法输入，本函数按"第二次出现视为缺列"处理。
/// plan38 S6：小 chunk 合并成大 chunk（PksScanExec 攒批用）。
///
/// 物理块 ~1024 行，DataFusion 算子（join probe/聚合）按批付固定开销——
/// 5860 个小批 vs 地板 1M 大批的批开销差千倍。这里把多个 chunk 逐列拼接
/// 到目标行数，再走一次 Arrow 转换。Shared 变体（Arc 共享列）转 owned
/// 拼接——马上要进 Arrow，Arc 的共享优势只对单列直出有意义，跨 chunk
/// 必然 concat。
///
/// 等价性：纯数据搬运，值/顺序/nulls 逐值不变；field_names 取首个 chunk
/// 的（流内同表同投影，调用方保证）；keys 顺序拼接。
/// plan38 S6 实验遗留（2026-08-29 攒批否决，未接线）：小 chunk 合并成
/// 大 chunk 的列拼接实现。实验结论：Shared→owned 克隆 O(n) 税 > 批开销
/// 节省（Q1 53→154ms，-3x），PksScanExec 已回退单 chunk 直出。保留本
/// 实现 + 单测语义，供 C 案（谓词下推后存活行重组）零拷贝版参考。
///
/// 等价性：纯数据搬运，值/顺序/nulls 逐值不变；field_names 取首个 chunk
/// 的（流内同表同投影，调用方保证）；keys 顺序拼接。
/// 返回 Err(原组)：任一列形态不可拼（缺列/跨变体）——调用方回退逐 chunk。
#[allow(dead_code)]
pub fn merge_columnar_chunks(
    chunks: Vec<ColumnarChunk>,
) -> Result<ColumnarChunk, Vec<ColumnarChunk>> {
    use crate::storage::pks_backend::ChunkColumn;
    if chunks.len() == 1 {
        // len==1 已检查；next() 必 Some，空组 Err 等价直通（调用方逐 chunk）
        return match chunks.into_iter().next() {
            Some(single) => Ok(single),
            None => Err(Vec::new()),
        };
    }
    let n_total: usize = chunks.iter().map(|c| c.num_rows()).sum();
    let Some(first) = chunks.first() else {
        return Err(chunks);
    };
    let field_names = first.field_names.clone();

    let merge_one = |col_idx: usize| -> Option<ChunkColumn> {
        let mut acc: Option<ChunkColumn> = None;
        for c in &chunks {
            let src = c.columns.get(col_idx)?; // 缺列 = 放弃合并
            let piece = match src {
                ChunkColumn::I64 { values, nulls } => ChunkColumn::I64 {
                    values: values.clone(),
                    nulls: nulls.clone(),
                },
                ChunkColumn::U64 { values, nulls } => ChunkColumn::U64 {
                    values: values.clone(),
                    nulls: nulls.clone(),
                },
                ChunkColumn::F64 { values, nulls } => ChunkColumn::F64 {
                    values: values.clone(),
                    nulls: nulls.clone(),
                },
                ChunkColumn::Bool { values, nulls } => ChunkColumn::Bool {
                    values: values.clone(),
                    nulls: nulls.clone(),
                },
                ChunkColumn::VarStr { bytes, offsets, nulls } => ChunkColumn::VarStr {
                    bytes: bytes.clone(),
                    offsets: offsets.clone(),
                    nulls: nulls.clone(),
                },
                ChunkColumn::Decimal128 { values, scale, nulls } => ChunkColumn::Decimal128 {
                    values: values.clone(),
                    scale: *scale,
                    nulls: nulls.clone(),
                },
                ChunkColumn::Compact(v) => ChunkColumn::Compact(v.clone()),
                ChunkColumn::SharedI64 { values, nulls } => ChunkColumn::I64 {
                    values: values.as_ref().clone(),
                    nulls: nulls.as_ref().clone(),
                },
                ChunkColumn::SharedF64 { values, nulls } => ChunkColumn::F64 {
                    values: values.as_ref().clone(),
                    nulls: nulls.as_ref().clone(),
                },
                ChunkColumn::SharedBool { values, nulls } => ChunkColumn::Bool {
                    values: values.as_ref().clone(),
                    nulls: nulls.as_ref().clone(),
                },
                ChunkColumn::SharedDecimal128 { values, scale, nulls } => {
                    ChunkColumn::Decimal128 {
                        values: values.as_ref().clone(),
                        scale: *scale,
                        nulls: nulls.as_ref().clone(),
                    }
                }
                // SharedVarStr 的 VarLenBuffer 自带 offsets——转 owned 可拼
                ChunkColumn::SharedVarStr { buf, nulls } => ChunkColumn::VarStr {
                    bytes: buf.raw_bytes().to_vec(),
                    offsets: buf.offsets().to_vec(),
                    nulls: nulls.as_ref().clone(),
                },
            };
            acc = Some(match acc {
                None => piece,
                Some(mut a) => {
                    concat_chunk_column(&mut a, &piece)?;
                    a
                }
            });
        }
        acc
    };

    let mut merged_cols: Vec<ChunkColumn> = Vec::with_capacity(field_names.len());
    for col_idx in 0..field_names.len() {
        match merge_one(col_idx) {
            Some(col) => merged_cols.push(col),
            // 任一列不可拼：整体放弃，原组返还（调用方逐 chunk 回退）
            None => return Err(chunks),
        }
    }
    let mut keys = Vec::with_capacity(n_total);
    for c in &chunks {
        keys.extend_from_slice(&c.keys);
    }
    Ok(ColumnarChunk {
        keys,
        columns: merged_cols,
        field_names,
    })
}

/// 两列拼接（原地 append b 到 a）。类型不匹配返回 None（调用方放弃合并）。
pub(super) fn concat_chunk_column(
    a: &mut crate::storage::pks_backend::ChunkColumn,
    b: &crate::storage::pks_backend::ChunkColumn,
) -> Option<()> {
    use crate::storage::pks_backend::ChunkColumn as CC;
    match (a, b) {
        (CC::I64 { values: va, nulls: na }, CC::I64 { values: vb, nulls: nb }) => {
            va.extend_from_slice(vb);
            na.extend_from_slice(nb);
        }
        (CC::U64 { values: va, nulls: na }, CC::U64 { values: vb, nulls: nb }) => {
            va.extend_from_slice(vb);
            na.extend_from_slice(nb);
        }
        (CC::F64 { values: va, nulls: na }, CC::F64 { values: vb, nulls: nb }) => {
            va.extend_from_slice(vb);
            na.extend_from_slice(nb);
        }
        (CC::Bool { values: va, nulls: na }, CC::Bool { values: vb, nulls: nb }) => {
            va.extend_from_slice(vb);
            na.extend_from_slice(nb);
        }
        (
            CC::VarStr {
                bytes: ba,
                offsets: oa,
                nulls: na,
            },
            CC::VarStr {
                bytes: bb,
                offsets: ob,
                nulls: nb,
            },
        ) => {
            let base = *oa.last()? as usize;
            for o in ob.iter().skip(1) {
                oa.push((base + *o as usize) as u32);
            }
            ba.extend_from_slice(bb);
            na.extend_from_slice(nb);
        }
        (
            CC::Decimal128 {
                values: va, nulls: na, ..
            },
            CC::Decimal128 {
                values: vb, nulls: nb, ..
            },
        ) => {
            va.extend_from_slice(vb);
            na.extend_from_slice(nb);
        }
        (CC::Compact(va), CC::Compact(vb)) => va.extend_from_slice(vb),
        _ => return None, // 跨变体拼接：语义不保（如 I64 vs SharedI64 已在入口归一，此处兜底）
    }
    Some(())
}
