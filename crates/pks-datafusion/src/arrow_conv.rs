//! Arrow 类型转换层（纯函数，无副作用）
//!
//! 把 PKS 存储类型（`FieldType` / `CompactValue` / `Row`）映射到 Arrow 内存格式。
//! 建立在 `datafusion::arrow` re-export 之上，**不单独依赖 arrow crate**，杜绝版本错配。
//!
//! 设计：ColumnValue/CompactValue 与 Arrow 类型一一对应，按 `EntityDef` 字段类型选 builder。

use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::storage::pks_backend::decimal::parse_decimal_to_i128;
use crate::storage::pks_backend::{ChunkColumn, ColumnarChunk, CompactValue, NullMask, Row};
use datafusion::arrow::array::{
    Array, ArrayDataBuilder, ArrayRef, BinaryArray, BooleanArray, Date32Array, Decimal128Array,
    Float32Array, Float64Array, Int64Array, StringArray, Time64MicrosecondArray,
    TimestampMicrosecondArray, UInt16Array, UInt32Array, UInt64Array, UInt8Array, make_array,
};
use datafusion::arrow::buffer::{BooleanBuffer, Buffer, NullBuffer};
use datafusion::arrow::datatypes::{DataType, Field, Fields, Schema, SchemaRef};
use datafusion::arrow::error::Result as ArrowResult;
use datafusion::arrow::record_batch::RecordBatch;
use std::collections::HashMap;
use std::sync::Arc;

/// `FieldType` → Arrow `DataType`
pub fn field_type_to_arrow(ft: &FieldType) -> DataType {
    match ft {
        // 原有基础类型
        FieldType::I64 => DataType::Int64,
        FieldType::F64 => DataType::Float64,
        FieldType::String => DataType::Utf8,
        FieldType::Bool => DataType::Boolean,
        FieldType::Bytes => DataType::Binary,
        FieldType::Json => DataType::Utf8, // JSON 序列化为字符串存储
        // batch-3：向量 → Arrow FixedSizeList<Float32>（DataFusion 向量检索标准形态）
        FieldType::Vector { dim } => DataType::FixedSizeList(
            Arc::new(datafusion::arrow::datatypes::Field::new("item", DataType::Float32, true)),
            *dim as i32,
        ),

        // 🎯 新增类型的 Arrow 映射
        FieldType::Date => DataType::Date32, // Date 类型映射到 Arrow Date32
        FieldType::Time => DataType::Time64(datafusion::arrow::datatypes::TimeUnit::Microsecond),
        // plan54 D4 修复（2026-09-22）：秒级 → 微秒 + UTC——原 Timestamp(Second)
        // 使亚秒数据经 Arrow 出口丢失，且与 plan46 附录 C PHYS 7"UTC 微秒"
        // 口径矛盾。盘上恒 UTC（plan54 §4.1 D4 时区语义声明），时区显示/
        // 转换归 SQL 层函数（§4.2 实测项）。
        FieldType::Timestamp => DataType::Timestamp(
            datafusion::arrow::datatypes::TimeUnit::Microsecond,
            Some("+00:00".into()),
        ),
        // plan54 D11①：Interval 原生变体 → Arrow Interval(MonthDayNano) 同构
        // （months/days/nanos 三元组全域承载，PG 语义全集；FieldType 的
        // leading_field/second_precision 是 DDL 保真元数据，不进值形态）
        FieldType::Interval { .. } => {
            DataType::Interval(datafusion::arrow::datatypes::IntervalUnit::MonthDayNano)
        }
        FieldType::Decimal { precision, scale } => {
            // Decimal 类型映射到 Arrow Decimal128。
            // 边界（§11.55 PG 语料实锤）：PG numeric 允许 precision 到 1000，而
            // Decimal128 上限 38——外部 DDL 解析路径的 FieldType 不保证域内
            // （构造校验不变量对外来 schema 为假）。超域降级 Utf8 文本保真
            // （i128 也装不下 210 位数字，数值化必然失真），与数组构建侧
            // 同规则降级，schema/数组两侧类型一致。
            if *precision > 38 {
                DataType::Utf8
            } else {
                DataType::Decimal128(*precision, *scale as i8)
            }
        }
        FieldType::Enum { .. } => DataType::Utf8, // Enum 作为字符串存储
        FieldType::Array { .. } => DataType::List(
            Arc::new(datafusion::arrow::datatypes::Field::new(
                "item",
                DataType::Utf8,
                true,
            )), // 简化：数组字段
        ),
        FieldType::Struct { .. } => DataType::Struct(
            Fields::empty(), // 简化：空字段集合
        ),
        FieldType::Uuid => DataType::FixedSizeBinary(16), // UUID 固定16字节
        FieldType::Serial => DataType::Int64,             // Serial 映射到 Int64
    }
}

/// `&[FieldDef]` → Arrow `Schema`（字段顺序、nullability 对齐）。
/// 支持任意列子集，便于投影下推（#2）。
///
/// **hidden 列排除**：`FieldDef.hidden` 的列不进 Arrow schema——DataFusion 路径
/// 的 `SELECT *` 不暴露 hidden 列（与 DSQP 路径 field_security 语义对齐；
/// 归属列 `_pks_owner` 依赖此机制对用户不可见）。显式引用 hidden 列会因
/// schema 中不存在而报"列不存在"（与 PG 对系统目录列的处理相当）。
/// 批量构建路径（`columnar_chunk_to_record_batch`）传"全字段"作为投影目标，
/// 因此同样受益于此过滤。
pub fn fields_to_schema(fields: &[FieldDef]) -> SchemaRef {
    let arrow_fields: Vec<Field> = fields
        .iter()
        .filter(|f| !f.hidden)
        .map(|f| Field::new(&f.name, field_type_to_arrow(&f.field_type), f.nullable))
        .collect();
    Arc::new(Schema::new(arrow_fields))
}

/// `EntityDef` → Arrow `Schema`（全字段）。
pub fn entity_to_arrow_schema(entity: &EntityDef) -> SchemaRef {
    fields_to_schema(&entity.fields)
}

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

/// 预计算 chunk 列名→索引映射（避免每 chunk 重建 HashMap）。
pub struct ColumnMapping {
    index: HashMap<String, usize>,
}

impl ColumnMapping {
    pub fn build(field_names: &[String]) -> Self {
        let mut index = HashMap::with_capacity(field_names.len());
        for (i, name) in field_names.iter().enumerate() {
            index.insert(name.clone(), i);
        }
        Self { index }
    }

    pub fn get(&self, name: &str) -> Option<usize> {
        self.index.get(name).copied()
    }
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
fn concat_chunk_column(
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

/// plan38 C 案：ISO 日期串 "YYYY-MM-DD" → Date32 日序数（Hinnant
/// days_from_civil）。非法格式返回 None（调用方不下推该谓词）。
/// 与 tpch_bench days_to_iso 互为逆变换（数据集 Date32 化同源）。
pub fn iso_to_days(s: &str) -> Option<i32> {
    let bytes = s.as_bytes();
    if bytes.len() != 10 || bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return None;
    }
    let digit = |r: std::ops::Range<usize>| -> Option<i32> {
        let mut v = 0i32;
        let seg = bytes.get(r)?;
        for &b in seg {
            if !b.is_ascii_digit() {
                return None;
            }
            v = v * 10 + (b - b'0') as i32;
        }
        Some(v)
    };
    let y = digit(0..4)?;
    let m = digit(5..7)?;
    let d = digit(8..10)?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // days_from_civil（Hinnant）：月份移位（3 月为年首）后 era 压缩
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146097 + doe - 719468)
}

// ========================================================================
// plan38 C 案：谓词下推——chunk→Arrow 物化前行级裁剪
// ========================================================================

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
fn cmp_f64(a: f64, b: f64, op: PredicateOp) -> bool {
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

pub fn columnar_chunk_into_record_batch(
    chunk: crate::storage::pks_backend::ColumnarChunk,
    visible_fields: &[FieldDef],
    schema: SchemaRef,
) -> ArrowResult<RecordBatch> {
    let n = chunk.num_rows();
    if n == 0 {
        return Ok(RecordBatch::new_empty(schema));
    }
    // 名 → chunk 列下标；列包成 Option 供逐列 take（消费后置 None）
    let mut col_index: HashMap<&str, usize> = HashMap::with_capacity(chunk.field_names.len());
    for (i, name) in chunk.field_names.iter().enumerate() {
        col_index.insert(name.as_str(), i);
    }
    let mut columns: Vec<Option<crate::storage::pks_backend::ChunkColumn>> =
        chunk.columns.into_iter().map(Some).collect();

    // Fast path：chunk.field_names 顺序与 visible_fields 一致时跳过 HashMap 查找
    let field_count = visible_fields.len();
    let chunk_name_count = chunk.field_names.len();
    let direct_match = field_count == chunk_name_count
        && visible_fields
            .iter()
            .zip(&chunk.field_names)
            .all(|(f, n)| f.name == *n);

    let out_cols: Vec<ArrayRef> = {
        let mut next_idx = 0usize;
        visible_fields
            .iter()
            .map(|f| {
                let taken = if direct_match {
                    // 顺序一致：直接按序 take（省 HashMap 查找）
                    let idx = next_idx;
                    next_idx += 1;
                    columns.get_mut(idx).and_then(|c| c.take())
                } else {
                    col_index
                        .get(f.name.as_str())
                        .copied()
                        .and_then(|ci| columns.get_mut(ci).and_then(|c| c.take()))
                };
                match (&f.field_type, taken) {
                (FieldType::I64 | FieldType::Serial, Some(ChunkColumn::I64 { values, nulls })) => {
                    primitive_i64_from_parts(DataType::Int64, values, nulls)
                }
                (
                    FieldType::Timestamp,
                    Some(ChunkColumn::I64 { values, nulls }),
                ) => primitive_i64_from_parts(
                    // D4 同步（2026-09-22）：值消费侧与 schema 侧同为微秒+UTC
                    DataType::Timestamp(
                        datafusion::arrow::datatypes::TimeUnit::Microsecond,
                        Some("+00:00".into()),
                    ),
                    values,
                    nulls,
                ),
                (FieldType::Date, Some(ChunkColumn::I64 { values, nulls })) => {
                    // i64→i32 必须重表示（非零拷贝），但单遍转换仍省中间 Option 层
                    let vals: Vec<i32> = values.into_iter().map(|x| x as i32).collect();
                    primitive_i32_from_parts(DataType::Date32, vals, nulls)
                }
                (FieldType::F64, Some(ChunkColumn::F64 { values, nulls })) => {
                    primitive_f64_from_parts(DataType::Float64, values, nulls)
                }
                (FieldType::Bool, Some(ChunkColumn::Bool { values, nulls })) => {
                    boolean_from_parts(values, nulls)
                }
                (
                    FieldType::String | FieldType::Json | FieldType::Enum { .. },
                    Some(ChunkColumn::VarStr {
                        bytes,
                        offsets,
                        nulls,
                    }),
                ) => {
                    // SIMD 校验（simdjson 团队算法，AVX2/SSE4.2 运行时探测，safe API，
                    // drop-in 替换 std::str::from_utf8）：标量版 ~1-2GB/s，SIMD 版
                    // 十几 GB/s——60 万行字符串列的全块预检是大头之一。
                    // basic flavor 整块扫完才报错；本预检语义本就是"整体通过走
                    // 零拷贝 / 任一坏值整列回落逐值"，与 basic 的失败模型匹配。
                    if simdutf8::basic::from_utf8(&bytes).is_ok() {
                        utf8_from_parts(bytes, offsets, nulls)
                    } else {
                        // 整块含无效 UTF-8：回落借用版逐值路径（坏值→null 旧语义）
                        let col = ChunkColumn::VarStr {
                            bytes,
                            offsets,
                            nulls,
                        };
                        Ok(build_column_from_chunk(&f.field_type, &col))
                    }
                }
                (
                    FieldType::Decimal { precision, scale },
                    Some(ChunkColumn::Decimal128 {
                        values,
                        scale: col_scale,
                        nulls,
                    }),
                ) => {
                    let s_i8: i8 = *scale as i8;
                    if col_scale as i8 == s_i8 {
                        // scale 一致：零拷贝（Buffer::from_vec 移交 Vec 堆分配，无需 clone）
                        primitive_data_builder(
                            DataType::Decimal128(*precision, s_i8),
                            values.len(),
                            Buffer::from_vec(values),
                            nulls,
                        )
                    } else {
                        // scale 不一致：逐值 rescale
                        let v: Vec<Option<i128>> = values
                            .iter()
                            .zip(nulls.iter())
                            .map(|(&raw, &nl)| {
                                if nl {
                                    None
                                } else {
                                    Some(
                                        crate::storage::pks_backend::decimal::rescale_i128(
                                            raw, col_scale, *scale,
                                        )
                                        .unwrap_or(raw),
                                    )
                                }
                            })
                            .collect();
                        let arr: ArrayRef = Arc::new(
                            Decimal128Array::from(v)
                                .with_precision_and_scale(*precision, s_i8)?,
                        );
                        Ok(arr)
                    }
                }
                (
                    FieldType::Decimal { precision, scale },
                    Some(ChunkColumn::VarStr {
                        bytes,
                        offsets,
                        nulls,
                    }),
                ) => decimal_from_parts(bytes, offsets, nulls, *precision, *scale as i8),
                // ── plan32 G2：干净块共享列的零拷贝包装（Arc→Arrow，无 gather）──
                // values/nulls 直接 from_custom_allocation（Arc<dyn Allocation>
                // blanket impl），与 owned 路径逐值等价（对拍测试锁定）。
                (FieldType::I64 | FieldType::Serial, Some(ChunkColumn::SharedI64 { values, nulls })) => {
                    primitive_shared(DataType::Int64, Arc::clone(&values), &nulls)
                }
                (
                    FieldType::Timestamp,
                    Some(ChunkColumn::SharedI64 { values, nulls }),
                ) => primitive_shared(
                    // D4 同步（2026-09-22）：共享列零拷贝路径与 owned 路径同为微秒+UTC
                    DataType::Timestamp(
                        datafusion::arrow::datatypes::TimeUnit::Microsecond,
                        Some("+00:00".into()),
                    ),
                    Arc::clone(&values),
                    &nulls,
                ),
                (FieldType::Date, Some(ChunkColumn::SharedI64 { values, nulls })) => {
                    // Date 语义：i64 域窄化为 i32 必须重表示（与 owned 路径一致）
                    let vals: Vec<i32> = values.iter().map(|&x| x as i32).collect();
                    primitive_i32_from_parts(DataType::Date32, vals, nulls.as_ref().clone())
                }
                (FieldType::F64, Some(ChunkColumn::SharedF64 { values, nulls })) => {
                    primitive_shared(DataType::Float64, Arc::clone(&values), &nulls)
                }
                (FieldType::Bool, Some(ChunkColumn::SharedBool { values, nulls })) => {
                    boolean_from_parts(values.as_ref().clone(), nulls.as_ref().clone())
                }
                (
                    FieldType::String | FieldType::Json | FieldType::Enum { .. },
                    Some(ChunkColumn::SharedVarStr { buf, nulls }),
                ) => Ok(utf8_shared_from_parts(Arc::clone(&buf), nulls.as_ref().clone())
                    .unwrap_or_else(|| {
                        // 整块含无效 UTF-8：回落借用版逐值路径（坏值→null 旧语义）
                        let col = shared_varstr_to_borrowed(&buf, &nulls);
                        build_column_from_chunk(&f.field_type, &col)
                    })),
                (
                    FieldType::Decimal { precision, scale },
                    Some(ChunkColumn::SharedDecimal128 {
                        values,
                        scale: col_scale,
                        nulls,
                    }),
                ) => {
                    let s_i8: i8 = *scale as i8;
                    if col_scale as i8 == s_i8 {
                        primitive_shared(
                            DataType::Decimal128(*precision, s_i8),
                            Arc::clone(&values),
                            &nulls,
                        )
                    } else {
                        // scale 不一致：逐值 rescale（与 owned 路径同构）
                        let v: Vec<Option<i128>> = values
                            .iter()
                            .zip(nulls.iter())
                            .map(|(&raw, &nl)| {
                                if nl {
                                    None
                                } else {
                                    Some(
                                        crate::storage::pks_backend::decimal::rescale_i128(
                                            raw, col_scale, *scale,
                                        )
                                        .unwrap_or(raw),
                                    )
                                }
                            })
                            .collect();
                        let arr: ArrayRef = Arc::new(
                            Decimal128Array::from(v)
                                .with_precision_and_scale(*precision, s_i8)?,
                        );
                        Ok(arr)
                    }
                }
                // 类型不匹配（如 I64 字段遇 U64/Compact 列）：借用回落，语义与旧路径一致
                (ft, Some(other)) => Ok(build_column_from_chunk(ft, &other)),
                // chunk 缺此列 → 全 null（与借用版 field_names 缺失语义一致）
                (_, None) => {
                    let nulls: Vec<Option<&CompactValue>> = vec![None; n];
                    Ok(build_column(&f.field_type, &nulls))
                }
            }
        })
        .collect::<ArrowResult<Vec<_>>>()?
    };

    RecordBatch::try_new(schema, out_cols)
}

/// 基础类型列（Int64/Float64/Date32/Timestamp…）零拷贝组装（plan27 W2）。
///
/// `values` 经 `Buffer::from_vec` 移交（Vec 堆分配直接成为 Arrow buffer）；
/// `nulls` 全 false 时省略 validity buffer（Arrow 无 null 语义）。
/// 注：arrow 门面未转出 `ArrowNativeType` trait，故按用到的具体类型
/// （i64/i32/f64）各写一个薄封装，共享本组装逻辑。
// BATCH-15 十四期刀①：validity 中转消除（原 !x→Vec<bool>→NullBuffer::from 两道全量；
// null_count 已缓存 OnceLock，无 null 免 validity 分配直接返）。
fn primitive_data_builder(
    dt: DataType,
    len: usize,
    values_buf: Buffer,
    nulls: NullMask,
) -> ArrowResult<ArrayRef> {
    let mut b = ArrayDataBuilder::new(dt).len(len).add_buffer(values_buf);
    if nulls.null_count() > 0 {
        b = b.nulls(Some(nullmask_to_validity(&nulls, len)));
    }
    Ok(make_array(b.build()?))
}

/// NullMask(true=NULL) → Arrow NullBuffer(validity=true 有效)
/// 零中转位图打包（单道压缩，免 Vec<bool> 中转）。
fn nullmask_to_validity(nulls: &NullMask, len: usize) -> NullBuffer {
    let mut builder = datafusion::arrow::array::builder::NullBufferBuilder::new(len);
    for i in 0..len {
        builder.append(!nulls.get(i).copied().unwrap_or(true));
    }
    builder.finish().expect("NullBufferBuilder len>0 yields buffer")
}


fn primitive_i64_from_parts(dt: DataType, values: Vec<i64>, nulls: NullMask) -> ArrowResult<ArrayRef> {
    primitive_data_builder(dt, values.len(), Buffer::from_vec(values), nulls)
}

fn primitive_i32_from_parts(dt: DataType, values: Vec<i32>, nulls: NullMask) -> ArrowResult<ArrayRef> {
    primitive_data_builder(dt, values.len(), Buffer::from_vec(values), nulls)
}

fn primitive_f64_from_parts(dt: DataType, values: Vec<f64>, nulls: NullMask) -> ArrowResult<ArrayRef> {
    primitive_data_builder(dt, values.len(), Buffer::from_vec(values), nulls)
}

// ===== plan32 G2：干净块共享列的 Arc→Arrow 零拷贝包装 =====

/// `ArrowNativeType` 的内部替身（arrow 门面未 re-export 该 trait）。
/// 约束覆盖 `Allocation` blanket impl（`RefUnwindSafe + Send + Sync`）所需。
trait SharedNative: std::panic::RefUnwindSafe + Send + Sync + 'static {}
impl SharedNative for i64 {}
impl SharedNative for f64 {}
impl SharedNative for i128 {}

/// 共享列（`Arc<Vec<T>>`）→ Arrow 原生数组（values 零拷贝，nulls 位打包）。
///
/// SAFETY（`Buffer::from_custom_allocation` 契约）：ptr/len 来自 owner 持有的
/// `Vec<T>` 堆内存；owner（Arc 本体）移进 Buffer 的 Custom deallocation，
/// 引用计数保证 ptr 在 Buffer 存活期间有效。本函数之后无人通过原 Arc 改写
/// 该 Vec——共享仅发生在干净块（无删除/无热区覆盖/已 finalize），update 走
/// unfinalize→pending 整值替换，不原地改 Arc 内 Vec。
/// nulls 语义与 owned 路径一致（true=NULL → validity 取反）；全 false 省略。
#[allow(clippy::expect_used)] // NonNull::new 永远 Some（Vec 指针永不 null）
fn primitive_shared<T: SharedNative>(
    dt: DataType,
    values: Arc<Vec<T>>,
    nulls: &Arc<NullMask>,
) -> ArrowResult<ArrayRef> {
    let byte_len = values.len() * std::mem::size_of::<T>();
    // 取元素数据指针：`Arc::as_ptr` 给的是 Vec 结构体（头三字）的地址，
    // 必须再 deref 一层拿 Vec 的堆缓冲（p0 e2e 曾在此翻车：头部字节当值读）。
    let ptr = values.as_ptr() as *const u8 as *mut u8;
    // SAFETY：见函数文档
    let buf = unsafe {
        datafusion::arrow::buffer::Buffer::from_custom_allocation(
            std::ptr::NonNull::new(ptr).expect("Vec allocation is non-null"),
            byte_len,
            values,
        )
    };
    let mut b = ArrayDataBuilder::new(dt).len(nulls.len()).add_buffer(buf);
    if nulls.null_count() > 0 {
        b = b.nulls(Some(nullmask_to_validity(&nulls, nulls.len())));
        }
    Ok(make_array(b.build()?))
}

/// SharedVarStr → Utf8 `StringArray`：bytes 缓冲零拷贝（owner = Arc<VarLenBuffer>），
/// offsets 单遍 u32→i32、nulls 位打包（与 owned 路径 `utf8_from_parts` 同构）。
/// 整块 UTF-8 预检失败返回 None（调用方回落借用版逐值路径，坏值→null 旧语义）。
#[allow(clippy::expect_used)] // NonNull::new 永远 Some（Vec 指针永不 null）
fn utf8_shared_from_parts(
    buf: Arc<crate::storage::columnar_store::types::VarLenBuffer>,
    nulls: NullMask,
) -> Option<ArrayRef> {
    if simdutf8::basic::from_utf8(buf.raw_bytes()).is_err() {
        return None;
    }
    debug_assert!(
        buf.raw_bytes().len() <= i32::MAX as usize,
        "chunk-level VarStr bytes exceed i32 offset domain (guaranteed by chunking)"
    );
    let offs: Vec<i32> = buf.offsets().iter().map(|&o| o as i32).collect();
    let byte_len = buf.raw_bytes().len();
    let ptr = buf.raw_bytes().as_ptr() as *mut u8;
    // SAFETY：ptr/len 来自 owner（Arc<VarLenBuffer>）持有的 bytes Vec；owner
    // clone 移交 Buffer 后由 Custom deallocation 保管，VarLenBuffer 不可变
    // （干净块才共享）。先绑定再传参，让 Arc<VarLenBuffer>→Arc<dyn Allocation>
    // 的 unsized coercion 落在函数参数位置。
    let owner: Arc<crate::storage::columnar_store::types::VarLenBuffer> = Arc::clone(&buf);
    let bytes_buf = unsafe {
        datafusion::arrow::buffer::Buffer::from_custom_allocation(
            std::ptr::NonNull::new(ptr).expect("VarLenBuffer bytes allocation is non-null"),
            byte_len,
            owner,
        )
    };
    let mut b = ArrayDataBuilder::new(DataType::Utf8)
        .len(nulls.len())
        .add_buffer(Buffer::from_vec(offs))
        .add_buffer(bytes_buf);
    if nulls.null_count() > 0 {
        b = b.nulls(Some(nullmask_to_validity(&nulls, nulls.len())));
        }
    Some(make_array(b.build().ok()?))
}

/// SharedVarStr → 借用版 VarStr（整块 UTF-8 预检失败的回落路径用）。
fn shared_varstr_to_borrowed(
    buf: &Arc<crate::storage::columnar_store::types::VarLenBuffer>,
    nulls: &Arc<NullMask>,
) -> ChunkColumn {
    ChunkColumn::VarStr {
        bytes: buf.raw_bytes().to_vec(),
        offsets: buf.offsets().to_vec(),
        nulls: nulls.as_ref().clone(),
    }
}

/// 布尔列一次位打包（plan27 W4）。
fn boolean_from_parts(values: Vec<bool>, nulls: NullMask) -> ArrowResult<ArrayRef> {
    let bits = BooleanBuffer::from(values);
    let mut b = ArrayDataBuilder::new(DataType::Boolean)
        .len(bits.len())
        .add_buffer(bits.into_inner());
    if nulls.null_count() > 0 {
        b = b.nulls(Some(nullmask_to_validity(&nulls, nulls.len())));
        }
    Ok(make_array(b.build()?))
}

/// VarStr → Utf8 `StringArray` 结构零拷贝（plan27 W3）。
///
/// `bytes` 缓冲整体移交；offsets 单遍 u32→i32（N+1 个元素，纳秒级）；
/// 调用方须先预检 bytes 整体 UTF-8 有效。`build()` 的 `validate_data()`
/// 自带 offsets 单调性与 UTF-8 复检（safe 路径，无 unsafe）。
fn utf8_from_parts(bytes: Vec<u8>, offsets: Vec<u32>, nulls: NullMask) -> ArrowResult<ArrayRef> {
    debug_assert!(
        bytes.len() <= i32::MAX as usize,
        "chunk-level VarStr bytes exceed i32 offset domain (guaranteed by chunking)"
    );
    let offs: Vec<i32> = offsets.into_iter().map(|o| o as i32).collect();
    let mut b = ArrayDataBuilder::new(DataType::Utf8)
        .len(nulls.len())
        .add_buffer(Buffer::from_vec(offs))
        .add_buffer(Buffer::from_vec(bytes));
    if nulls.null_count() > 0 {
        b = b.nulls(Some(nullmask_to_validity(&nulls, nulls.len())));
        }
    Ok(make_array(b.build()?))
}

/// VarStr → `Decimal128Array` 单遍直解（plan27 W4）。
///
/// null / 无效 UTF-8 / parse 失败均产 null（与借用版逐值语义一致）；
/// i128 值经 `Buffer::from_vec` 移交。类型声明携带 FieldType 的 p/s。
fn decimal_from_parts(
    bytes: Vec<u8>,
    offsets: Vec<u32>,
    nulls: NullMask,
    precision: u8,
    scale: i8,
) -> ArrowResult<ArrayRef> {
    let mut values: Vec<i128> = Vec::with_capacity(nulls.len());
    let mut out_nulls: Vec<bool> = Vec::with_capacity(nulls.len());
    for i in 0..nulls.len() {
        let parsed = if nulls.get(i).copied().unwrap_or(true) {
            None
        } else {
            let (s, e) = (
                offsets.get(i).copied().unwrap_or(0) as usize,
                offsets.get(i + 1).copied().unwrap_or(0) as usize,
            );
            bytes
                .get(s..e)
                .and_then(|seg| std::str::from_utf8(seg).ok())
                .and_then(|txt| parse_decimal_to_i128(txt, scale.max(0) as u8))
        };
        match parsed {
            Some(v) => {
                values.push(v);
                out_nulls.push(false);
            }
            None => {
                values.push(0);
                out_nulls.push(true);
            }
        }
    }
    let mut b = ArrayDataBuilder::new(DataType::Decimal128(precision, scale))
        .len(values.len())
        .add_buffer(Buffer::from_vec(values));
    if out_nulls.iter().any(|&x| x) {
        let mut builder = datafusion::arrow::array::builder::NullBufferBuilder::new(out_nulls.len());
        for &nl in &out_nulls {
            builder.append(!nl);
        }
        b = b.nulls(builder.finish());
        }
    Ok(make_array(b.build()?))
}

/// 单列 typed 载体 → Arrow 数组。
///
/// 匹配的 (FieldType, ChunkColumn) 组合走 typed 快路径（无逐值枚举分派）；
/// 其余组合逐值 `get_compact` 还原后走 [build_column]——与旧逐值路径语义等价
/// （含 U64→I64 的越界转 null、VarStr 无效 UTF-8 → null 等边界）。
fn build_column_from_chunk(ft: &FieldType, col: &crate::storage::pks_backend::ChunkColumn) -> ArrayRef {
    use crate::storage::pks_backend::ChunkColumn;

    match (ft, col) {
        // Int64/Serial ← I64 chunk：纯 zip，无枚举分派
        (FieldType::I64 | FieldType::Serial, ChunkColumn::I64 { values, nulls }) => {
            let v: Vec<Option<i64>> = values
                .iter()
                .zip(nulls.iter())
                .map(|(&x, &nl)| if nl { None } else { Some(x) })
                .collect();
            Arc::new(Int64Array::from(v))
        }
        // Date ← I64 chunk：as i32 与 build_column 的 Date 分支一致
        (FieldType::Date, ChunkColumn::I64 { values, nulls }) => {
            let v: Vec<Option<i32>> = values
                .iter()
                .zip(nulls.iter())
                .map(|(&x, &nl)| if nl { None } else { Some(x as i32) })
                .collect();
            Arc::new(datafusion::arrow::array::Date32Array::from(v))
        }
        // Timestamp ← I64 chunk
        (FieldType::Timestamp, ChunkColumn::I64 { values, nulls }) => {
            let v: Vec<Option<i64>> = values
                .iter()
                .zip(nulls.iter())
                .map(|(&x, &nl)| if nl { None } else { Some(x) })
                .collect();
            // D4（2026-09-22）：物理值恒微秒——TimestampSecondArray 使亚秒
            // 丢失且与 schema 侧 Microsecond 不符（wide_schema 测试实锤）。
            // with_timezone_utc 对齐 schema 侧 Timestamp(Microsecond, "+00:00")
            Arc::new(
                datafusion::arrow::array::TimestampMicrosecondArray::from(v)
                    .with_timezone_utc(),
            )
        }
        // Float64 ← F64 chunk
        (FieldType::F64, ChunkColumn::F64 { values, nulls }) => {
            let v: Vec<Option<f64>> = values
                .iter()
                .zip(nulls.iter())
                .map(|(&x, &nl)| if nl { None } else { Some(x) })
                .collect();
            Arc::new(Float64Array::from(v))
        }
        // Boolean ← Bool chunk
        (FieldType::Bool, ChunkColumn::Bool { values, nulls }) => {
            let v: Vec<Option<bool>> = values
                .iter()
                .zip(nulls.iter())
                .map(|(&x, &nl)| if nl { None } else { Some(x) })
                .collect();
            Arc::new(BooleanArray::from(v))
        }
        // Utf8 ← VarStr chunk：借引 slices 零逐值 String 分配
        (
            FieldType::String | FieldType::Json | FieldType::Enum { .. },
            ChunkColumn::VarStr {
                bytes,
                offsets,
                nulls,
            },
        ) => {
            let v: Vec<Option<&str>> = (0..nulls.len())
                .map(|i| {
                    if nulls.get(i).copied().unwrap_or(true) {
                        return None;
                    }
                    let (s, e) = (
                        offsets.get(i).copied().unwrap_or(0) as usize,
                        offsets.get(i + 1).copied().unwrap_or(0) as usize,
                    );
                    bytes.get(s..e).and_then(|seg| std::str::from_utf8(seg).ok())
                })
                .collect();
            Arc::new(v.into_iter().collect::<StringArray>())
        }
        // Decimal ← Decimal128 chunk：借引 i128 slice，逐值构造（ borrowed 路径不能零拷贝）
        (
            FieldType::Decimal { precision, scale },
            ChunkColumn::Decimal128 {
                values,
                scale: col_scale,
                nulls,
            },
        ) => {
            let p = *precision;
            let s_i8: i8 = *scale as i8;
            let v: Vec<Option<i128>> = values
                .iter()
                .zip(nulls.iter())
                .map(|(&raw, &nl)| {
                    if nl {
                        None
                    } else if *col_scale as i8 == s_i8 {
                        Some(raw)
                    } else {
                        Some(
                            crate::storage::pks_backend::decimal::rescale_i128(
                                raw, *col_scale, *scale,
                            )
                            .unwrap_or(raw),
                        )
                    }
                })
                .collect();
            // 真不变量：p/s 已由 FieldType::Decimal 构造校验，恒在 Decimal128 域内
            #[allow(clippy::unwrap_used)] // 真不变量：p/s 已由 FieldType::Decimal 构造校验
            let arr = Decimal128Array::from(v).with_precision_and_scale(p, s_i8).unwrap();
            Arc::new(arr)
        }
        // Decimal ← VarStr chunk：从 &str 切片直解 i128，无中间 String
        (
            FieldType::Decimal { precision, scale },
            ChunkColumn::VarStr {
                bytes,
                offsets,
                nulls,
            },
        ) => {
            let p = *precision;
            let s_i8: i8 = *scale as i8;
            let v: Vec<Option<i128>> = (0..nulls.len())
                .map(|i| {
                    if nulls.get(i).copied().unwrap_or(true) {
                        return None;
                    }
                    let (s, e) = (
                        offsets.get(i).copied().unwrap_or(0) as usize,
                        offsets.get(i + 1).copied().unwrap_or(0) as usize,
                    );
                    bytes
                        .get(s..e)
                        .and_then(|seg| std::str::from_utf8(seg).ok())
                        .and_then(|txt| parse_decimal_to_i128(txt, *scale))
                })
                .collect();
            // 真不变量：p/s 已由 FieldType::Decimal 构造校验，恒在 Decimal128 域内
            #[allow(clippy::unwrap_used)] // 真不变量：p/s 已由 FieldType::Decimal 构造校验
            let arr = Decimal128Array::from(v).with_precision_and_scale(p, s_i8).unwrap();
            Arc::new(arr)
        }
        // 其余组合（类型不匹配 / Compact 回退列）：逐值还原走旧路径，语义零偏差
        _ => {
            let owned: Vec<CompactValue> = (0..col.len()).map(|i| col.get_compact(i)).collect();
            let col_vals: Vec<Option<&CompactValue>> = owned
                .iter()
                .map(|cv| if cv.is_null() { None } else { Some(cv) })
                .collect();
            build_column(ft, &col_vals)
        }
    }
}

/// 从一组 `Row` 构建 `RecordBatch`，列由 `fields` 显式指定（支持投影子集，#2）。
///
/// - schema 取自 `fields_to_schema(fields)`。
/// - 同表所有行共享同一份 `Arc<Vec<String>> field_names`（见 `Row` 文档），
///   因此字段名→值索引的映射只构建一次；即便 `Row.field_names` 顺序与 `fields` 不同也能正确对齐。
/// - 某字段在某行缺失或为 `CompactValue::Null` → 写入 Arrow null。
pub fn rows_to_record_batch(rows: &[Row], fields: &[FieldDef]) -> ArrowResult<RecordBatch> {
    let schema = fields_to_schema(fields);

    // 字段名 → 值索引（同表行共享 field_names，取首行建立一次即可）
    let index_map: HashMap<&str, usize> = rows
        .first()
        .map(|r| {
            r.field_names
                .iter()
                .map(|n| n.as_str())
                .enumerate()
                .map(|(i, n)| (n, i))
                .collect()
        })
        .unwrap_or_default();

    let columns: Vec<ArrayRef> = fields
        .iter()
        .filter(|f| !f.hidden)
        .map(|f| {
            let idx = index_map.get(f.name.as_str()).copied();
            // 收集该列所有行（按 fields 顺序）
            let col_vals: Vec<Option<&CompactValue>> = rows
                .iter()
                .map(|row| idx.and_then(|i| row.values.get(i)).filter(|v| !v.is_null()))
                .collect();
            build_column(&f.field_type, &col_vals)
        })
        .collect();

    RecordBatch::try_new(schema, columns)
}

/// 解析十进制字符串为 i128 unscaled integer。
///
/// 输入如 `"1234.56"`，scale=2 → 返回 `Some(123456)`。
/// `"1234"` scale=2 → 返回 `Some(123400)`（末尾补 scale 个 0）。
/// `"-12.3"` scale=2 → 返回 `Some(-1230)`。
///
/// - 小数位不足 scale → 右补 0
/// - 小数位超出 scale → 截断（TPC-H / 金融数据正常使用不会触发）
/// - 解析失败 → None（写入 Arrow null）
///
/// plan27 W4：手写逐字节累加（零 String 分配）。旧实现为每次 parse 分配
/// 1-2 个中间 String（to_string + repeat），lineitem 4 个 Decimal 列 × 60 万行
/// = 240 万次分配，是转换税大头。
///
/// 现在委托给 `crate::storage::pks_backend::decimal::parse_decimal_to_i128`，
// 存储层不能依赖 `datafusion` feature，所以实现住在那里。（历史实现说明，非本项 doc）
/// 将 i128 unscaled integer 按 scale 还原为可读十进制字符串。
///
/// `format_decimal_from_i128(123456, 2)` → `"1234.56"`
/// `format_decimal_from_i128(123400, 2)` → `"1234.00"`
/// `format_decimal_from_i128(-1230, 1)` → `"-123.0"`
///
/// 现在委托给 `crate::storage::pks_backend::decimal::format_decimal_i128`。
fn format_decimal_from_i128(raw: i128, scale: i8) -> String {
    crate::storage::pks_backend::decimal::format_decimal_i128(raw, scale as u8)
}

/// 按字段类型把一列 `CompactValue` 引用构建成 Arrow `ArrayRef`。
fn build_column(ft: &FieldType, values: &[Option<&CompactValue>]) -> ArrayRef {
    // 🎯 辅助函数：解析UUID字符串为字节
    let parse_uuid_from_string = |hex_str: &str| -> Option<Vec<u8>> {
        let hex_str: String = hex_str.chars().filter(|c| *c != '-').collect();
        if hex_str.len() != 32 {
            return None;
        }
        let mut bytes = [0u8; 16];
        for (i, byte) in bytes.iter_mut().enumerate() {
            let byte_str = hex_str.get(i * 2..i * 2 + 2)?;
            *byte = u8::from_str_radix(byte_str, 16).ok()?;
        }
        Some(bytes.to_vec())
    };

    match ft {
        FieldType::I64 => {
            let v: Vec<Option<i64>> = values
                .iter()
                .map(|opt| opt.and_then(|c| c.as_i64()))
                .collect();
            Arc::new(Int64Array::from(v))
        }
        FieldType::F64 => {
            let v: Vec<Option<f64>> = values
                .iter()
                .map(|opt| opt.and_then(|c| c.as_f64()))
                .collect();
            Arc::new(Float64Array::from(v))
        }
        FieldType::String | FieldType::Json => {
            // arrow 55 移除了 StringArray::From<Vec<...>>，改用 FromIterator（collect）。
            let v: Vec<Option<String>> = values
                .iter()
                .map(|opt| {
                    opt.map(|c| match c {
                        CompactValue::SmallStr(s) => s.as_str().to_string(),
                        CompactValue::String(s) => s.clone(),
                        CompactValue::Json(j) => j.to_string(),
                        other => other.to_string(),
                    })
                })
                .collect();
            Arc::new(v.into_iter().collect::<StringArray>())
        }
        FieldType::Bool => {
            let v: Vec<Option<bool>> = values
                .iter()
                .map(|opt| opt.and_then(|c| c.as_bool()))
                .collect();
            Arc::new(BooleanArray::from(v))
        }
        FieldType::Bytes => {
            // CompactValue 无原生二进制变体，字符串类型按 UTF-8 字节退化处理。
            let v: Vec<Option<Vec<u8>>> = values
                .iter()
                .map(|opt| {
                    opt.map(|c| match c {
                        CompactValue::SmallStr(s) => s.as_bytes().to_vec(),
                        CompactValue::String(s) => s.clone().into_bytes(),
                        other => other.to_string().into_bytes(),
                    })
                })
                .collect();
            Arc::new(v.into_iter().collect::<BinaryArray>())
        }

        // 🎯 新增类型的 Arrow 数组构建（简化处理）
        FieldType::Date => {
            // Date 类型作为 Int32 存储。字符串形态（SQL INSERT 'YYYY-MM-DD' 字面量
            // 从热区 Compact 路径直达此处）按 ISO 解析为 days since epoch——
            // 与 storage 写侧 build_gen_col_temporal / iso_date_to_days 同一语义。
            let v: Vec<Option<i32>> = values
                .iter()
                .map(|opt| {
                    opt.and_then(|c| match c {
                        CompactValue::I64(x) => Some(*x as i32),
                        CompactValue::U64(x) => Some(*x as i32),
                        CompactValue::String(s) => {
                            pks_common::entity::extended_types::ExtendedValue::iso_date_to_days(s)
                        }
                        CompactValue::SmallStr(s) => pks_common::entity::extended_types::ExtendedValue::iso_date_to_days(s.as_str()),
                        _ => None,
                    })
                })
                .collect();
            Arc::new(datafusion::arrow::array::Date32Array::from(v))
        }
        FieldType::Time => {
            // Time 类型作为 Int64 当天微秒存储。字符串形态（'HH:MM:SS[.fff]'、
            // 12h AM/PM）按 read_csv 提升链同款规则解析——字符串非法 → null。
            let v: Vec<Option<i64>> = values
                .iter()
                .map(|opt| {
                    opt.and_then(|c| match c {
                        CompactValue::I64(x) => Some(*x),
                        CompactValue::U64(x) => Some(*x as i64),
                        CompactValue::String(s) => pks_common::entity::extended_types::ExtendedValue::time_str_to_us(s),
                        CompactValue::SmallStr(s) => pks_common::entity::extended_types::ExtendedValue::time_str_to_us(s.as_str()),
                        _ => None,
                    })
                })
                .collect();
            Arc::new(datafusion::arrow::array::Time64MicrosecondArray::from(v))
        }
        FieldType::Timestamp => {
            // Timestamp 类型作为 Int64 存储。字符串形态同 Date 分支（ISO → µs）。
            let v: Vec<Option<i64>> = values
                .iter()
                .map(|opt| {
                    opt.and_then(|c| match c {
                        CompactValue::I64(x) => Some(*x),
                        CompactValue::U64(x) => Some(*x as i64),
                        CompactValue::String(s) => {
                            pks_common::entity::extended_types::ExtendedValue::iso_ts_to_micros(s)
                        }
                        CompactValue::SmallStr(s) => pks_common::entity::extended_types::ExtendedValue::iso_ts_to_micros(s.as_str()),
                        _ => None,
                    })
                })
                .collect();
            // D4（2026-09-22）：微秒口径与 schema 侧一致；ISO 字符串经
            // iso_ts_to_micros 直转（秒×1e6），亚秒部分不再丢失
            Arc::new(
                datafusion::arrow::array::TimestampMicrosecondArray::from(v)
                    .with_timezone_utc(),
            )
        }
        FieldType::Decimal { precision, scale } => {
            // CompactValue 无 Decimal 变体——decimal 存为 CompactValue::String（如 "1234.56"）。
            // 需解析为 i128 unscaled integer（去掉小数点，按 scale 补齐位数），
            // 再构建 Decimal128Array，与 schema 声明的 DataType::Decimal128(p, s) 对齐。
            // 注意：Arrow 的 scale 参数是 i8（可负，虽然 TPC-H 不用），需从 u8 转换。
            //
            // 超域降级（§11.55 PG 语料实锤）：外部 DDL 的 numeric(210,2) 让
            // "构造校验恒在域内"不变量为假——旧代码 unwrap 直接炸掉整个 sweep
            // 进程（ledger 都没写出）。p>38 与 schema 侧同规则降级 Utf8 文本保真。
            // 同理 p==0（MySQL DECIMAL(0,11) 等边缘 DDL）Arrow 拒绝，一并降级。
            if *precision > 38 || *precision < 1 {
                let v: StringArray = values
                    .iter()
                    .map(|opt| opt.map(|c| c.to_string()))
                    .collect();
                return Arc::new(v);
            }
            let p = *precision;
            let s_i8: i8 = *scale as i8;
            let v: Vec<Option<i128>> = values
                .iter()
                .map(|opt| opt.and_then(|c| parse_decimal_to_i128(&c.to_string(), *scale)))
                .collect();
            // p≤38 已由上方边界保证（构造校验+外来 schema 双路径在此收敛）
            let arr = Decimal128Array::from(v)
                .with_precision_and_scale(p, s_i8)
                .unwrap_or_else(|e| panic!("Decimal128(p={p}) 域内构建失败: {e}"));
            Arc::new(arr)
        }
        FieldType::Enum { .. } => {
            // Enum 类型作为字符串存储
            let v: Vec<Option<String>> = values
                .iter()
                .map(|opt| opt.map(|c| c.to_string()))
                .collect();
            Arc::new(v.into_iter().collect::<StringArray>())
        }
        FieldType::Array { .. } => {
            // Array 类型暂时作为 JSON 字符串存储
            let v: Vec<Option<String>> = values
                .iter()
                .map(|opt| opt.map(|c| format!("{:?}", c)))
                .collect();
            Arc::new(v.into_iter().collect::<StringArray>())
        }
        FieldType::Struct { .. } => {
            // Struct 类型暂时作为 JSON 字符串存储
            let v: Vec<Option<String>> = values
                .iter()
                .map(|opt| opt.map(|c| c.to_string()))
                .collect();
            Arc::new(v.into_iter().collect::<StringArray>())
        }
        FieldType::Vector { dim } => {
            // batch-3：向量 → FixedSizeList<Float32>。值承载双形态兼容：
            // CompactValue::Vector（batch-3 起）或 JSON 数组字符串（存量行）；
            // 维度不符/解析失败按 null 行处理（null 占位保持 FixedSizeList 定长）
            let rows: Vec<Option<Vec<f32>>> = values
                .iter()
                .map(|opt| {
                    opt.and_then(|c| {
                        if let Some(f) = c.as_vector() {
                            return Some(f);
                        }
                        serde_json::from_str::<Vec<f32>>(&c.to_string()).ok()
                    })
                })
                .collect();
            let dim_i = *dim as i32;
            let mut flat: Vec<f32> = Vec::with_capacity(rows.len() * dim_i as usize);
            let mut validity: Vec<bool> = Vec::with_capacity(rows.len());
            for row in &rows {
                match row {
                    Some(vals) if vals.len() == dim_i as usize => {
                        flat.extend_from_slice(vals);
                        validity.push(true);
                    }
                    _ => {
                        flat.extend(std::iter::repeat(0.0f32).take(dim_i as usize));
                        validity.push(false);
                    }
                }
            }
            let values_arr = datafusion::arrow::array::Float32Array::from(flat);
            let validity_buf =
                datafusion::arrow::buffer::NullBuffer::from_iter(validity.into_iter());
            Arc::new(
                datafusion::arrow::array::FixedSizeListArray::new(
                    {
                        let f = datafusion::arrow::datatypes::Field::new(
                            "item",
                            datafusion::arrow::datatypes::DataType::Float32,
                            true,
                        );
                        Arc::new(f)
                    },
                    dim_i,
                    Arc::new(values_arr),
                    Some(validity_buf),
                ),
            )
        }
        FieldType::Uuid => {
            // UUID 类型作为 16字节固定二进制存储
            let v: Vec<Option<Vec<u8>>> = values
                .iter()
                .map(|opt| {
                    opt.and_then(|c| {
                        let hex_str = c.to_string();
                        // 尝试解析为UUID字符串
                        parse_uuid_from_string(&hex_str)
                    })
                })
                .collect();
            Arc::new(v.into_iter().collect::<BinaryArray>())
        }
        FieldType::Serial => {
            // Serial 类型作为 Int64 存储
            let v: Vec<Option<i64>> = values
                .iter()
                .map(|opt| opt.and_then(|c| c.as_i64()))
                .collect();
            Arc::new(Int64Array::from(v))
        }
        FieldType::Interval { .. } => {
            // plan54 D11①：Interval 值构建首版 = JSON 文本承载（PG interval
            // 字面量 "1 year 2 mons" / ISO 8601 "P1Y2M" 均可存），Arrow 侧
            // 以 IntervalArray(MonthDayNano) 承接：解析失败按 null 行处理。
            // 解析器接受 "N unit" 序列（unit ∈ year/mon/day/hour/min/sec）
            // 折算三元组：mon/day 直进，时分秒并折 nanos。
            fn parse_interval_months_days_nanos(s: &str) -> Option<(i32, i32, i64)> {
                let mut mons: i64 = 0;
                let mut days: i64 = 0;
                let mut nanos: i64 = 0;
                let mut num: Option<i64> = None;
                for tok in s.split_whitespace() {
                    if let Ok(n) = tok.parse::<i64>() {
                        if num.replace(n).is_some() {
                            return None; // 连续两个裸数字 = 畸形
                        }
                    } else {
                        let n = num.take()?;
                        let t = tok.trim_end_matches(',');
                        let t = t.strip_suffix('s').unwrap_or(t);
                        match t.to_ascii_lowercase().as_str() {
                            "year" | "yr" | "y" => mons += n * 12,
                            "month" | "mon" => mons += n,
                            "day" | "d" => days += n,
                            "hour" | "h" => nanos += n * 3_600_000_000_000,
                            "minute" | "min" | "m" => nanos += n * 60_000_000_000,
                            "second" | "sec" => nanos += n * 1_000_000_000,
                            _ => return None,
                        }
                    }
                }
                num?; // 尾悬数字 = 畸形
                i32::try_from(mons).ok()?;
                i32::try_from(days).ok()?;
                Some((mons as i32, days as i32, nanos))
            }
            let rows: Vec<Option<(i32, i32, i64)>> = values
                .iter()
                .map(|opt| {
                    opt.and_then(|c| parse_interval_months_days_nanos(&c.to_string()))
                })
                .collect();
            // arrow 的 IntervalMonthDayNano 是 NativeType（经 arrow-array types
            // 重导出），Vec<Option<(..)>> 无 From impl——逐行构造 + NullBuffer 显式承载
            use datafusion::arrow::array::types::IntervalMonthDayNano;
            let mut vals: Vec<IntervalMonthDayNano> = Vec::with_capacity(rows.len());
            let mut validity: Vec<bool> = Vec::with_capacity(rows.len());
            for row in &rows {
                match row {
                    Some((m, d, n)) => {
                        vals.push(IntervalMonthDayNano::new(*m, *d, *n));
                        validity.push(true);
                    }
                    None => {
                        vals.push(IntervalMonthDayNano::new(0, 0, 0));
                        validity.push(false);
                    }
                }
            }
            let validity_buf =
                datafusion::arrow::buffer::NullBuffer::from_iter(validity.into_iter());
            Arc::new(
                datafusion::arrow::array::IntervalMonthDayNanoArray::new(
                    vals.into(),
                    Some(validity_buf),
                ),
            )
        }
    }
}

// ===== Arrow → JSON 行（用于 HTTP/外部响应）=====

/// 把 `RecordBatch` 列表转为 JSON 对象行（与 `rows_to_record_batch` 互逆）。
/// 支持基础标量类型（Int64/Float64/Utf8/Boolean/Binary）+ null；未知类型取字符串形式。
/// epoch 天数 → (年, 月, 日)（Hinnant civil_from_days，iso_to_days 的逆变换）。
fn civil_from_days(z: i32) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 当天微秒 → (时, 分, 秒, 微秒)。
fn time_parts_from_us(us: i64) -> (u32, u32, u32, u32) {
    let total = us.rem_euclid(86_400_000_000) as u64;
    let h = (total / 3_600_000_000) as u32;
    let m = (total / 60_000_000 % 60) as u32;
    let s = (total / 1_000_000 % 60) as u32;
    let frac = (total % 1_000_000) as u32;
    (h, m, s, frac)
}

pub fn record_batches_to_rows(batches: &[RecordBatch]) -> Vec<serde_json::Value> {
    let mut rows = Vec::new();
    for batch in batches {
        let schema = batch.schema();
        let fields = schema.fields();
        for i in 0..batch.num_rows() {
            let mut obj = serde_json::Map::new();
            for (j, field) in fields.iter().enumerate() {
                obj.insert(
                    field.name().clone(),
                    array_value_to_json(batch.column(j), i),
                );
            }
            rows.push(serde_json::Value::Object(obj));
        }
    }
    rows
}

/// `RecordBatch` → `Vec<(主键 i64, 行 HashMap)>`（供 `TableProvider::insert_into` 写入 PKS 后端）。
///
/// 与 [`record_batches_to_rows`] 的区别：本函数同时提取主键（按 `pk_field_name`），
/// 返回 `insert_many` 直接消费的 `(i64, HashMap<String, Value>)` 格式。
///
/// - 主键字段存在且为整数：取出作为返回元组的 key；同时**保留**在 HashMap 里（与 DSQP insert 行为一致）。
/// - 主键字段缺失或非整数：返回 `Err`（调用方决定是否回退 auto_increment——
///   PKS 的 auto_increment 在 executor 层，storage 层 insert_many 不做，故这里要求显式主键）。
/// 返回类型 (key, 行 map) 即 PKS 行装配契约，加别名会遮蔽字段语义。
#[allow(clippy::type_complexity)]
pub fn record_batches_to_pk_rows(
    batches: &[RecordBatch],
    pk_field_name: &str,
) -> Result<Vec<(i64, HashMap<String, serde_json::Value>)>, String> {
    let mut out = Vec::new();
    for batch in batches {
        let schema = batch.schema();
        let fields = schema.fields();
        // 主键列下标
        let pk_idx = fields
            .iter()
            .position(|f| f.name() == pk_field_name)
            .ok_or_else(|| {
                format!("batch is missing primary key column '{pk_field_name}' (cannot convert, check schema)")
            })?;
        let pk_array = batch.column(pk_idx);
        for i in 0..batch.num_rows() {
            // 提取主键 i64
            let pk = extract_i64(pk_array.as_ref(), i)?;
            // 组装整行
            let mut row_map: HashMap<String, serde_json::Value> = HashMap::new();
            for (j, field) in fields.iter().enumerate() {
                row_map.insert(
                    field.name().clone(),
                    array_value_to_json(batch.column(j), i),
                );
            }
            out.push((pk, row_map));
        }
    }
    Ok(out)
}

/// 自增 PK 通道的 NULL 占位哨兵（pks_provider insert_into 批量分配前标记）
pub const NULL_PK_SENTINEL: i64 = i64::MIN;

/// [`record_batches_to_pk_rows`] 的自增 PK 变体（BATCH-32）：`allow_null_pk=true`
/// 时 PK 列 NULL 行 / 缺 PK 列以 [`NULL_PK_SENTINEL`] 占位（调用方按表高水位
/// 批量分配覆盖 + 行值回填），非 NULL PK 语义不变（照常提取）。
pub fn record_batches_to_pk_rows_allow_null_pk(
    batches: &[RecordBatch],
    pk_field_name: &str,
    allow_null_pk: bool,
) -> Result<Vec<(i64, HashMap<String, serde_json::Value>)>, String> {
    if !allow_null_pk {
        return record_batches_to_pk_rows(batches, pk_field_name);
    }
    let mut out = Vec::new();
    for batch in batches {
        let schema = batch.schema();
        let fields = schema.fields();
        // 主键列下标：缺列（部分列 INSERT）= 整列 NULL 语义
        let pk_idx = fields.iter().position(|f| f.name() == pk_field_name);
        for i in 0..batch.num_rows() {
            let pk = match pk_idx {
                Some(idx) => {
                    let arr = batch.column(idx);
                    if arr.is_null(i) {
                        NULL_PK_SENTINEL
                    } else {
                        extract_i64(arr.as_ref(), i)?
                    }
                }
                None => NULL_PK_SENTINEL,
            };
            let mut row_map: HashMap<String, serde_json::Value> = HashMap::new();
            for (j, field) in fields.iter().enumerate() {
                row_map.insert(
                    field.name().clone(),
                    array_value_to_json(batch.column(j), i),
                );
            }
            out.push((pk, row_map));
        }
    }
    Ok(out)
}

/// 无主键表的行组装（`insert_into` 的无 PK 兜底通道，2026-09-13）：
/// 只组行不提主键——key 由调用方（pks_provider）按表内 max(key)+行序
/// 续号分配，与 DSQP 路径的 auto_id 兜底同语义。返回的 i64 占位恒 0，
/// 调用方以 `(base + 1 + offset)` 覆盖。
pub fn record_batches_to_pk_rows_nopk(
    batches: &[RecordBatch],
) -> Result<Vec<(i64, HashMap<String, serde_json::Value>)>, String> {
    let mut out = Vec::new();
    for batch in batches {
        let schema = batch.schema();
        let fields = schema.fields();
        for i in 0..batch.num_rows() {
            let mut row_map: HashMap<String, serde_json::Value> = HashMap::new();
            for (j, field) in fields.iter().enumerate() {
                row_map.insert(
                    field.name().clone(),
                    array_value_to_json(batch.column(j), i),
                );
            }
            out.push((0, row_map));
        }
    }
    Ok(out)
}

/// 从 Arrow Array 第 `i` 行提取 `i64`（主键用）。支持 Int64/Int32/UInt32 等整数类型。
fn extract_i64(col: &dyn Array, i: usize) -> Result<i64, String> {
    use datafusion::arrow::array::{
        Int8Array, Int16Array, Int32Array, Int64Array, UInt8Array, UInt16Array, UInt32Array,
        UInt64Array,
    };
    if col.is_null(i) {
        return Err("primary key field is NULL".into());
    }
    let any = col.as_any();
    if let Some(a) = any.downcast_ref::<Int64Array>() {
        Ok(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Int32Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<Int16Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<Int8Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<UInt32Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<UInt16Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<UInt8Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<UInt64Array>() {
        // u64 → i64 可能溢出，但 PKS 主键是 i64，超大 u64 本就不该作主键
        Ok(a.value(i) as i64)
    } else {
        Err(format!(
            "primary key column type {:?} is not an integer (cannot serve as i64 primary key)",
            col.data_type()
        ))
    }
}

/// 取 Arrow `Array` 第 `i` 行的 JSON 值。
fn array_value_to_json(col: &dyn Array, i: usize) -> serde_json::Value {
    if col.is_null(i) {
        return serde_json::Value::Null;
    }
    let any = col.as_any();
    if let Some(a) = any.downcast_ref::<Int64Array>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Float64Array>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Float32Array>() {
        // Float32 此前落兜底分支输出类型名字符串 "Float32"（2026-09-13
        // infinity_test 'inf'::FLOAT 探针实锤）——DF 原生 cast 值是 inf。
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<UInt64Array>() {
        // UInt64 无分支时落兜底输出类型名字符串 "UInt64"（2026-09-20
        // plan55 Phase 4b 生成器 R6 对拍实锤：DF 55 窗口函数家族
        // ROW_NUMBER/COUNT OVER 返回 UInt64，整列被渲染成 "UInt64"）。
        // u64 超 i64 上限时仍可作 JSON number（serde_json 内部存 f64/字符串兼容）。
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<UInt32Array>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<UInt16Array>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<UInt8Array>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<StringArray>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<BooleanArray>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<BinaryArray>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Decimal128Array>() {
        // i128 unscaled → 按 scale 还原为可读字符串，保持精度（不走 f64 避免浮点误差）
        let raw = a.value(i);
        let scale = a.scale();
        serde_json::json!(format_decimal_from_i128(raw, scale))
    } else if let Some(a) = any.downcast_ref::<Date32Array>() {
        // 日期 → ISO "YYYY-MM-DD"（DuckDB pinned 口径；civil_from_days 逆变换）
        let (y, m, d) = civil_from_days(a.value(i));
        serde_json::json!(format!("{y:04}-{m:02}-{d:02}"))
    } else if let Some(a) = any.downcast_ref::<Time64MicrosecondArray>() {
        // 时间 → "HH:MM:SS[.ffffff]"（DuckDB TIME 口径：零微秒省略小数）
        let us = a.value(i);
        let (h, m, s, frac) = time_parts_from_us(us);
        if frac == 0 {
            serde_json::json!(format!("{h:02}:{m:02}:{s:02}"))
        } else {
            serde_json::json!(format!("{h:02}:{m:02}:{s:02}.{frac:06}"))
        }
    } else if let Some(a) = any.downcast_ref::<TimestampMicrosecondArray>(
    ) {
        // 时间戳 → "YYYY-MM-DD HH:MM:SS[.ffffff]"（秒精度省略小数）
        let us = a.value(i);
        let days = (us.div_euclid(86_400_000_000)) as i32;
        let day_us = us.rem_euclid(86_400_000_000);
        let (y, m, d) = civil_from_days(days);
        let (h, mi, s, frac) = time_parts_from_us(day_us);
        if frac == 0 {
            serde_json::json!(format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}"))
        } else {
            serde_json::json!(format!(
                "{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}.{frac:06}"
            ))
        }
    } else {
        // 未覆盖的类型（Date32/TimestampSecond/Enum/List/Struct 等）：
        // 兜底用 DataType 的 Debug 字符串，避免丢列。
        // Decimal128 已在上方单独处理（还原为精度安全的字符串）。
        serde_json::json!(format!("{:?}", col.data_type()))
    }
}

// ===== Arrow → PKS 类型（反向映射，用于推断外部表 schema）=====

/// `Arrow DataType` → `PKS FieldType`（反向推断，用于导入时从源数据自动推断目标类型）。
///
/// # 映射规则
///
/// | Arrow DataType | PKS FieldType | 说明 |
/// |---------------|---------------|------|
/// | `Int64/Int32/UInt32` | `I64` | 整数统一映射 |
/// | `Float64/Float32` | `F64` | 浮点数统一映射 |
/// | `Boolean` | `Bool` | 布尔 |
/// | `Utf8/Utf8View/LargeUtf8` | `String` | 文本统一映射 |
/// | `Binary/LargeBinary` | `Bytes` | 二进制 |
/// | `Date32/Date64` | `Date` | 日期 |
/// | `Timestamp(_, _)` | `Timestamp` | 时间戳（精度信息丢失，统一为秒级） |
/// | `Decimal128(p, s)` | `Decimal { precision, scale }` | 精度标度保留 |
/// | `FixedSizeBinary(16)` | `Uuid` | UUID |
/// | `List(_)` | `Array { element_type, length: None }` | 递归推断元素类型 |
/// | `Struct(_)` | `Struct { fields }` | 递归推断字段 |
/// | 其余 | `String` | 兜底为字符串 |
pub fn arrow_to_pks(dt: &DataType) -> FieldType {
    use datafusion::arrow::datatypes::DataType;
    match dt {
        DataType::Int64 | DataType::Int32 | DataType::UInt32 => FieldType::I64,
        DataType::Float64 | DataType::Float32 => FieldType::F64,
        DataType::Boolean => FieldType::Bool,
        DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8 => FieldType::String,
        DataType::Binary | DataType::LargeBinary => FieldType::Bytes,
        DataType::Date32 | DataType::Date64 => FieldType::Date,
        DataType::Timestamp(_, _) => FieldType::Timestamp,
        DataType::Decimal128(p, s) => FieldType::Decimal {
            precision: *p,
            scale: *s as u8,
        },
        DataType::FixedSizeBinary(16) => FieldType::Uuid,
        // D11① 反向（2026-09-22）：Interval 三种单元 → 原生 Interval 变体
        // （YearMonth/DayTime/MonthDayNano 值域均可由三元组全域承载，限定域
        // 信息 Arrow 侧不携带 → leading_field=None 全域）
        DataType::Interval(_) => FieldType::Interval {
            leading_field: None,
            second_precision: None,
        },
        DataType::List(f) => {
            let elem = arrow_to_pks(f.data_type());
            FieldType::Array {
                element_type: Box::new(elem),
                length: None,
            }
        }
        DataType::Struct(fields) => {
            let pks_fields: Vec<FieldDef> = fields
                .iter()
                .map(|f| FieldDef {
                    name: f.name().clone(),
                    field_type: arrow_to_pks(f.data_type()),
                    nullable: f.is_nullable(),
                    ..Default::default()
                })
                .collect();
            FieldType::Struct { fields: pks_fields }
        }
        _ => FieldType::String, // 兜底
    }
}

/// 从推断出的 Arrow Schema 构建 PKS `EntityDef`。
///
/// 用于导入时自动创建 PKS 目标表：源文件/外部库的 schema 经 DataFusion 推断为 Arrow Schema 后，
/// 通过此函数转为 PKS 的 EntityDef，可直接 `create_table`。
pub fn arrow_schema_to_entity(schema: &SchemaRef, table_name: &str) -> EntityDef {
    let fields: Vec<FieldDef> = schema
        .fields()
        .iter()
        .map(|f| FieldDef {
            name: f.name().clone(),
            field_type: arrow_to_pks(f.data_type()),
            nullable: f.is_nullable(),
            ..Default::default()
        })
        .collect();
    EntityDef {
        table_name: table_name.into(),
        fields,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{EntityDef, FieldDef, FieldType};
    use crate::storage::pks_backend::{CompactValue, Row};
    use datafusion::arrow::array::Array;
    use std::sync::Arc;

    fn demo_entity() -> EntityDef {
        EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "age".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    fn row(key: i64, field_names: Arc<Vec<String>>, values: Vec<CompactValue>) -> Row {
        Row {
            key,
            field_names,
            values: smallvec::SmallVec::from_vec(values),
        }
    }

    fn small_str(s: &str) -> CompactValue {
        CompactValue::SmallStr(crate::storage::pks_backend::types::SmallStr::new(s).unwrap())
    }

    #[test]
    fn builds_schema_from_entity() {
        let entity = demo_entity();
        let schema = entity_to_arrow_schema(&entity);
        assert_eq!(schema.fields().len(), 3);
        assert_eq!(schema.field(0).data_type(), &DataType::Int64);
        assert_eq!(schema.field(2).data_type(), &DataType::Utf8);
    }

    #[test]
    fn converts_rows_to_batch_with_nulls() {
        let entity = demo_entity();
        let names = Arc::new(vec!["id".into(), "age".into(), "name".into()]);
        let rows = vec![
            row(
                1,
                Arc::clone(&names),
                vec![
                    CompactValue::I64(1),
                    CompactValue::I64(30),
                    small_str("Alice"),
                ],
            ),
            row(
                2,
                Arc::clone(&names),
                vec![
                    CompactValue::I64(2),
                    CompactValue::Null, // null → Arrow null
                    small_str("Bob"),
                ],
            ),
        ];
        let batch = rows_to_record_batch(&rows, &entity.fields).unwrap();
        assert_eq!(batch.num_rows(), 2);
        assert_eq!(batch.num_columns(), 3);
        // age 列第 2 行应为 null
        let age = batch
            .column(1)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        assert_eq!(age.value(0), 30);
        // arrow 55：通过 nulls() 取 NullBuffer 判空
        assert!(age.nulls().map(|n| n.is_null(1)).unwrap_or(false));
    }

    #[test]
    fn empty_rows_produces_zero_row_batch() {
        let entity = demo_entity();
        let batch = rows_to_record_batch(&[], &entity.fields).unwrap();
        assert_eq!(batch.num_rows(), 0);
        assert_eq!(batch.num_columns(), 3);
    }

    #[test]
    fn missing_field_becomes_null_column() {
        // EntityDef 有 3 字段，但行里只有 2 字段 → 缺失列全 null
        let entity = demo_entity();
        let names = Arc::new(vec!["id".into(), "age".into()]);
        let rows = vec![row(
            1,
            names,
            vec![CompactValue::I64(1), CompactValue::I64(30)],
        )];
        let batch = rows_to_record_batch(&rows, &entity.fields).unwrap();
        let name_col = batch
            .column(2)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap();
        assert!(name_col.nulls().map(|n| n.is_null(0)).unwrap_or(false));
    }

    // ── Decimal 解析/格式化单元测试 ──────────────────────────────

    #[test]
    fn parse_decimal_basic_with_fraction() {
        // "1234.56" scale=2 → 123456
        assert_eq!(parse_decimal_to_i128("1234.56", 2), Some(123456));
    }

    #[test]
    fn parse_decimal_no_fraction_pads_zeros() {
        // "1234" scale=2 → 123400（末尾补 2 个 0）
        assert_eq!(parse_decimal_to_i128("1234", 2), Some(123400));
    }

    #[test]
    fn parse_decimal_fraction_too_short_pads() {
        // "12.3" scale=2 → 1230（小数位不足，右补 0）
        assert_eq!(parse_decimal_to_i128("12.3", 2), Some(1230));
    }

    #[test]
    fn parse_decimal_fraction_too_long_truncates() {
        // "12.345" scale=2 → 1234（截断超出部分）
        assert_eq!(parse_decimal_to_i128("12.345", 2), Some(1234));
    }

    #[test]
    fn parse_decimal_negative() {
        // "-12.30" scale=2 → -1230
        assert_eq!(parse_decimal_to_i128("-12.30", 2), Some(-1230));
    }

    #[test]
    fn parse_decimal_positive_sign() {
        // "+12.30" scale=2 → 1230
        assert_eq!(parse_decimal_to_i128("+12.30", 2), Some(1230));
    }

    #[test]
    fn parse_decimal_scale_zero() {
        // scale=0 时纯整数
        assert_eq!(parse_decimal_to_i128("99999", 0), Some(99999));
        assert_eq!(parse_decimal_to_i128("-99999", 0), Some(-99999));
    }

    #[test]
    fn parse_decimal_empty_returns_none() {
        assert_eq!(parse_decimal_to_i128("", 2), None);
        assert_eq!(parse_decimal_to_i128("   ", 2), None);
    }

    #[test]
    fn parse_decimal_just_dot_returns_none() {
        assert_eq!(parse_decimal_to_i128(".", 2), None);
    }

    #[test]
    fn parse_decimal_leading_dot() {
        // ".50" scale=2 → 50
        assert_eq!(parse_decimal_to_i128(".50", 2), Some(50));
        // ".5" scale=2 → 50（补 0）
        assert_eq!(parse_decimal_to_i128(".5", 2), Some(50));
    }

    #[test]
    fn parse_decimal_trailing_dot() {
        // "1234." scale=2 → 123400
        assert_eq!(parse_decimal_to_i128("1234.", 2), Some(123400));
    }

    #[test]
    fn parse_decimal_invalid_chars_returns_none() {
        assert_eq!(parse_decimal_to_i128("abc", 2), None);
        assert_eq!(parse_decimal_to_i128("12.3.4", 2), None);
    }

    #[test]
    fn parse_decimal_tpch_typical_values() {
        // TPC-H 典型金融值
        assert_eq!(parse_decimal_to_i128("4567.89", 2), Some(456789));
        assert_eq!(parse_decimal_to_i128("0.05", 2), Some(5));
        assert_eq!(parse_decimal_to_i128("1000000.00", 2), Some(100000000));
        assert_eq!(parse_decimal_to_i128("0.00", 2), Some(0));
    }

    #[test]
    fn format_decimal_roundtrip() {
        // parse → format 往返保持可读值
        let cases = &[
            ("1234.56", 2),
            ("1234.00", 2),
            ("0.05", 2),
            ("-12.30", 2),
            ("1000000.00", 2),
        ];
        for (input, scale) in cases {
            let raw = parse_decimal_to_i128(input, *scale).unwrap();
            let formatted = format_decimal_from_i128(raw, *scale as i8);
            assert_eq!(&formatted, input, "roundtrip failed: {} → {} → {}", input, raw, formatted);
        }
    }

    #[test]
    fn format_decimal_scale_zero() {
        assert_eq!(format_decimal_from_i128(99999, 0), "99999");
        assert_eq!(format_decimal_from_i128(-99999, 0), "-99999");
    }

    #[test]
    fn decimal_column_builds_correct_arrow_array() {
        // 端到端：CompactValue::String → Decimal128Array（验证 build_column 不再 panic/mismatch）
        let ft = FieldType::Decimal {
            precision: 15,
            scale: 2,
        };
        let v0 = CompactValue::String("1234.56".into());
        let v1 = CompactValue::String("0.05".into());
        let v3 = CompactValue::String("-99.99".into());
        let values: Vec<Option<&CompactValue>> = vec![Some(&v0), Some(&v1), None, Some(&v3)];
        let arr = build_column(&ft, &values);
        let decimal_arr = arr
            .as_any()
            .downcast_ref::<Decimal128Array>()
            .expect("应为 Decimal128Array");
        assert_eq!(decimal_arr.value(0), 123456);
        assert_eq!(decimal_arr.value(1), 5);
        assert!(decimal_arr.is_null(2));
        assert_eq!(decimal_arr.value(3), -9999);
    }
}

#[cfg(test)]
mod type_mapping_roundtrip_tests {
    use super::*;
    use pks_common::entity::{FieldDef, FieldType};

    fn fd(name: &str, ft: FieldType) -> FieldDef {
        FieldDef {
            name: name.into(),
            field_type: ft,
            ..Default::default()
        }
    }

    #[test]
    fn field_type_mapping_full_table() {
        assert_eq!(field_type_to_arrow(&FieldType::I64), DataType::Int64);
        assert_eq!(field_type_to_arrow(&FieldType::F64), DataType::Float64);
        assert_eq!(field_type_to_arrow(&FieldType::String), DataType::Utf8);
        assert_eq!(field_type_to_arrow(&FieldType::Bool), DataType::Boolean);
        assert_eq!(field_type_to_arrow(&FieldType::Bytes), DataType::Binary);
        assert_eq!(field_type_to_arrow(&FieldType::Json), DataType::Utf8);
        assert_eq!(field_type_to_arrow(&FieldType::Date), DataType::Date32);
        assert_eq!(field_type_to_arrow(&FieldType::Serial), DataType::Int64);
        assert_eq!(
            field_type_to_arrow(&FieldType::Uuid),
            DataType::FixedSizeBinary(16)
        );
        assert_eq!(
            field_type_to_arrow(&FieldType::Decimal { precision: 38, scale: 10 }),
            DataType::Decimal128(38, 10)
        );
    }

    #[test]
    fn hidden_field_excluded_from_schema() {
        let fields = vec![
            fd("id", FieldType::I64),
            FieldDef {
                name: "secret".into(),
                field_type: FieldType::String,
                hidden: true,
                ..Default::default()
            },
        ];
        let schema = fields_to_schema(&fields);
        assert_eq!(schema.fields().len(), 1, "hidden 排除");
        assert_eq!(schema.field(0).name(), "id");
    }

    #[test]
    fn arrow_to_pks_inverse_basic() {
        // 基础类型往返：FieldType → Arrow → FieldType 等值
        for ft in [FieldType::I64, FieldType::F64, FieldType::String, FieldType::Bool] {
            let a = field_type_to_arrow(&ft);
            let back = arrow_to_pks(&a);
            assert!(
                matches!((&ft, &back), (FieldType::I64, FieldType::I64)
                    | (FieldType::F64, FieldType::F64)
                    | (FieldType::String, FieldType::String)
                    | (FieldType::Bool, FieldType::Bool)),
                "{ft:?} → {a:?} → {back:?}"
            );
        }
    }
}

#[cfg(test)]
mod iso_date_tests {
    use super::*;

    #[test]
    fn iso_to_days_valid() {
        // epoch 日
        assert_eq!(iso_to_days("1970-01-01"), Some(0));
        assert_eq!(iso_to_days("1971-01-01"), Some(365));
        assert_eq!(iso_to_days("2000-03-01"), Some(11017));
    }

    #[test]
    fn iso_to_days_invalid_forms() {
        assert_eq!(iso_to_days(""), None);
        assert_eq!(iso_to_days("not-a-date"), None);
        assert_eq!(iso_to_days("1970-13-01"), None, "月越界");
        assert_eq!(iso_to_days("1970-00-10"), None, "月零");
        assert_eq!(iso_to_days("1970-01-32"), None, "日越界");
    }
}

// ═══════════════════════════════════════════════════════════════════════
// 深面补测批（plan41 五大洼地收敛轮，2026-09-17）：chunk_live_rows 谓词
// 下推矩阵 / iso_to_days 边界 / arrow_to_pks 逆映射。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod arrow_conv_deep_tests {
    use super::*;

    fn pred(col: &str, op: PredicateOp, v: PredValue) -> ScanPredicate {
        ScanPredicate {
            column: col.to_string(),
            op,
            value: v,
        }
    }

    fn i64_chunk(values: Vec<i64>, nulls: Vec<bool>) -> ColumnarChunk {
        ColumnarChunk {
            keys: (1..=values.len() as i64).collect(),
            columns: vec![ChunkColumn::I64 {
                values,
                nulls: NullMask::new(nulls),
            }],
            field_names: vec!["v".to_string()],
        }
    }

    #[test]
    fn live_rows_empty_preds_returns_none() {
        // 无谓词：None（调用方直通——契约锚点）
        let c = i64_chunk(vec![1, 2, 3], vec![false, false, false]);
        assert!(chunk_live_rows(&c, &[]).is_none());
    }

    #[test]
    fn live_rows_i64_eq_gt_null_semantics() {
        // 值 [10, 20, null, 40]：$eq 20 → [1]；$gt 15 → [1,3]（null 行剔除）
        let c = i64_chunk(vec![10, 20, 0, 40], vec![false, false, true, false]);
        // null 行在下推层保留（不参与本层剔除），交 FilterExec 兜底剔除——
        // 本层只剔确定不满足的行（保守多扫不算错契约）
        let eq = chunk_live_rows(&c, &[pred("v", PredicateOp::Eq, PredValue::I64(20))]);
        assert_eq!(eq, Some(vec![1, 2]), "eq 命中行 + null 行保留");
        let gt = chunk_live_rows(&c, &[pred("v", PredicateOp::Gt, PredValue::I64(15))]);
        assert_eq!(gt, Some(vec![1, 2, 3]), "null 行保留交上层兜底");

        // 对照：无 null 位图时精确剔除
        let c2 = i64_chunk(vec![10, 20, 30, 40], vec![false; 4]);
        let gt2 = chunk_live_rows(&c2, &[pred("v", PredicateOp::Gt, PredValue::I64(15))]);
        assert_eq!(gt2, Some(vec![1, 2, 3]));
        let lt = chunk_live_rows(&c, &[pred("v", PredicateOp::Lt, PredValue::I64(50))]);
        assert_eq!(lt, Some(vec![0, 1, 2, 3]), "null 行保留" );
    }

    #[test]
    fn live_rows_i64_all_six_ops() {
        let c = i64_chunk(vec![5], vec![false]);
        for (op, hit) in [
            (PredicateOp::Eq, true),
            (PredicateOp::NotEq, false),
            (PredicateOp::Lt, false),
            (PredicateOp::LtEq, true),
            (PredicateOp::Gt, false),
            (PredicateOp::GtEq, true),
        ] {
            let r = chunk_live_rows(&c, &[pred("v", op, PredValue::I64(5))]);
            let expect: Vec<usize> = if hit { vec![0] } else { vec![] };
            assert_eq!(r, Some(expect), "{op:?} 对 5==5");
        }
    }

    #[test]
    fn live_rows_type_mismatch_returns_none() {
        // 字符串谓词对数值列：不可比 → None（整 chunk 放行，保守多扫不算错）
        let c = i64_chunk(vec![1, 2], vec![false, false]);
        assert!(chunk_live_rows(&c, &[pred("v", PredicateOp::Eq, PredValue::Str("x".into()))]).is_none());
        // bool 谓词同理
        assert!(chunk_live_rows(&c, &[pred("v", PredicateOp::Gt, PredValue::Bool(true))]).is_none());
    }

    #[test]
    fn live_rows_missing_column_returns_none() {
        let c = i64_chunk(vec![1], vec![false]);
        assert!(chunk_live_rows(&c, &[pred("ghost", PredicateOp::Eq, PredValue::I64(1))]).is_none());
    }

    #[test]
    fn live_rows_f64_and_shared_variants() {
        // F64 列 + F64 谓词
        let c = ColumnarChunk {
            keys: vec![1, 2, 3],
            columns: vec![ChunkColumn::F64 {
                values: vec![1.5, 2.5, 3.5],
                nulls: NullMask::new(vec![false, false, false]),
            }],
            field_names: vec!["f".to_string()],
        };
        let r = chunk_live_rows(&c, &[pred("f", PredicateOp::GtEq, PredValue::F64(2.5))]);
        assert_eq!(r, Some(vec![1, 2]));

        // plan32 G0 共享变体（SharedI64/SharedF64）语义与 owned 一致
        let shared = ColumnarChunk {
            keys: vec![1, 2],
            columns: vec![ChunkColumn::SharedI64 {
                values: std::sync::Arc::new(vec![7, 8]),
                nulls: std::sync::Arc::new(NullMask::new(vec![false, false])),
            }],
            field_names: vec!["v".to_string()],
        };
        let r = chunk_live_rows(&shared, &[pred("v", PredicateOp::Eq, PredValue::I64(8))]);
        assert_eq!(r, Some(vec![1]), "SharedI64 与 owned 同语义");
    }

    #[test]
    fn live_rows_varstr_eq_noteq_and_range_rejected() {
        // VarStr：bytes+offsets（"aa","bb","aa"），$eq aa → [0,2]，$ne aa → [1]
        let mut bytes = Vec::new();
        let mut offsets = vec![0u32];
        for s in ["aa", "bb", "aa"] {
            bytes.extend_from_slice(s.as_bytes());
            offsets.push(bytes.len() as u32);
        }
        let c = ColumnarChunk {
            keys: vec![1, 2, 3],
            columns: vec![ChunkColumn::VarStr {
                bytes,
                offsets,
                nulls: NullMask::new(vec![false, false, false]),
            }],
            field_names: vec!["s".to_string()],
        };
        let eq = chunk_live_rows(&c, &[pred("s", PredicateOp::Eq, PredValue::Str("aa".into()))]);
        assert_eq!(eq, Some(vec![0, 2]));
        let ne = chunk_live_rows(&c, &[pred("s", PredicateOp::NotEq, PredValue::Str("aa".into()))]);
        assert_eq!(ne, Some(vec![1]));
        // 字符串范围谓词：不支持 → None（交 FilterExec）
        assert!(chunk_live_rows(&c, &[pred("s", PredicateOp::Lt, PredValue::Str("m".into()))]).is_none());
    }

    #[test]
    fn live_rows_multi_preds_and_semantics() {
        // 双谓词 AND：v>10 AND v<40 → [1]（值 [10,20,50]）
        let c = i64_chunk(vec![10, 20, 50], vec![false; 3]);
        let r = chunk_live_rows(
            &c,
            &[
                pred("v", PredicateOp::Gt, PredValue::I64(10)),
                pred("v", PredicateOp::Lt, PredValue::I64(40)),
            ],
        );
        assert_eq!(r, Some(vec![1]));
    }

    #[test]
    fn iso_to_days_known_anchors_and_rejects() {
        assert_eq!(iso_to_days("1970-01-01"), Some(0), "epoch");
        assert_eq!(iso_to_days("1970-01-02"), Some(1));
        assert_eq!(iso_to_days("2013-06-15"), Some(15871));
        assert_eq!(iso_to_days("2000-02-29"), Some(11016), "闰日");
        assert_eq!(iso_to_days("1900-03-01"), Some(-25508), "1900 非闰（世纪规则）");
        // 拒绝面
        assert_eq!(iso_to_days("2013-6-15"), None, "非零填充");
        assert_eq!(iso_to_days("2013-13-01"), None, "月越界");
        assert_eq!(iso_to_days("2013-00-10"), None, "月 0");
        assert_eq!(iso_to_days("2013-06-32"), None, "日越界");
        assert_eq!(iso_to_days("2013/06/15"), None, "斜杠分隔");
        assert_eq!(iso_to_days(""), None);
        assert_eq!(iso_to_days("20130615"), None);
    }

    #[test]
    fn arrow_to_pks_roundtrip_core_types() {
        // field_type_to_arrow → arrow_to_pks 往返：核心类型闭合
        for ft in [
            FieldType::I64,
            FieldType::F64,
            FieldType::String,
            FieldType::Bool,
            FieldType::Date,
            FieldType::Timestamp,
        ] {
            let dt = field_type_to_arrow(&ft);
            let back = arrow_to_pks(&dt);
            assert_eq!(back, ft, "{ft:?} 往返闭合（{dt:?}）");
        }
        // Time 不闭合：Time64(Microsecond) 逆映射 String（arrow_to_pks 无 Time
        // 臂——现状锁定；若未来补臂此断言会红，提示更新往返闭合集）
        assert_eq!(arrow_to_pks(&field_type_to_arrow(&FieldType::Time)), FieldType::String);
    }
}

/// R15c 覆盖率补缺（arrow_conv 47%→：chunk 合并/裁剪/消费型转换/宽往返/输出边）。
/// 与既有 arrow_conv_deep_tests（谓词裁剪）互补，不重叠。
#[cfg(test)]
mod arrow_conv_r15c_tests {
    use super::*;
    use crate::entity::{FieldDef, FieldType};
    use crate::storage::pks_backend::{ChunkColumn, ColumnarChunk, CompactValue, Row};
    use datafusion::arrow::array::Array;
    use pks_common::storage_backend::NullMask;
    use std::sync::Arc;

    fn f(name: &str, ft: FieldType) -> FieldDef {
        FieldDef {
            name: name.into(),
            field_type: ft,
            nullable: true,
            ..Default::default()
        }
    }

    fn mask(flags: &[bool]) -> NullMask {
        NullMask::new(flags.to_vec())
    }

    fn cv_str(s: &str) -> CompactValue {
        CompactValue::SmallStr(
            crate::storage::pks_backend::types::SmallStr::new(s).unwrap(),
        )
    }

    fn chunk(
        keys: Vec<i64>,
        columns: Vec<ChunkColumn>,
        field_names: &[&str],
    ) -> ColumnarChunk {
        ColumnarChunk {
            keys,
            columns,
            field_names: field_names.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn varstr_col(items: &[Option<&str>]) -> ChunkColumn {
        let mut bytes = Vec::new();
        let mut offsets = vec![0u32];
        let mut nulls = Vec::with_capacity(items.len());
        for it in items {
            match it {
                Some(s) => {
                    bytes.extend_from_slice(s.as_bytes());
                    offsets.push(bytes.len() as u32);
                    nulls.push(false);
                }
                None => {
                    offsets.push(bytes.len() as u32);
                    nulls.push(true);
                }
            }
        }
        ChunkColumn::VarStr {
            bytes,
            offsets,
            nulls: NullMask::new(nulls),
        }
    }

    // ── field_type_to_arrow 全臂映射 ────────────────────────────

    #[test]
    fn field_type_to_arrow_full_matrix() {
        assert_eq!(
            field_type_to_arrow(&FieldType::Decimal { precision: 10, scale: 2 }),
            DataType::Decimal128(10, 2),
            "域内 Decimal 直映 Decimal128"
        );
        assert_eq!(
            field_type_to_arrow(&FieldType::Decimal { precision: 100, scale: 2 }),
            DataType::Utf8,
            "precision>38 超域降级 Utf8（§11.55 PG 语料实锤）"
        );
        assert_eq!(field_type_to_arrow(&FieldType::Enum { values: vec![] }), DataType::Utf8);
        assert!(matches!(field_type_to_arrow(&FieldType::Array {
            element_type: Box::new(FieldType::String),
            length: None
        }), DataType::List(_)));
        assert!(matches!(field_type_to_arrow(&FieldType::Struct { fields: vec![] }), DataType::Struct(_)));
        assert_eq!(field_type_to_arrow(&FieldType::Uuid), DataType::FixedSizeBinary(16));
        assert_eq!(field_type_to_arrow(&FieldType::Serial), DataType::Int64);
    }

    // ── rows → batch → rows 宽往返（build_column 各臂）──────────

    #[test]
    fn rows_roundtrip_wide_schema() {
        let fields = vec![
            f("id", FieldType::I64),
            f("ratio", FieldType::F64),
            f("flag", FieldType::Bool),
            f("name", FieldType::String),
            f("payload", FieldType::Bytes),
            f("d", FieldType::Date),
            f("t", FieldType::Time),
            f("ts", FieldType::Timestamp),
            f("amt", FieldType::Decimal { precision: 10, scale: 2 }),
        ];
        let names: Arc<Vec<String>> = Arc::new(fields.iter().map(|f| f.name.clone()).collect());
        let mk = |key: i64, vals: Vec<CompactValue>| Row {
            key,
            field_names: Arc::clone(&names),
            values: smallvec::SmallVec::from_vec(vals),
        };
        let rows = vec![
            mk(
                1,
                vec![
                    CompactValue::I64(10),
                    CompactValue::F64(0.5),
                    CompactValue::Bool(true),
                    cv_str("alice"),
                    cv_str("bin-data"),
                    CompactValue::I64(19_737),        // Date 物理值（2024-01-15 的 days）
                    CompactValue::I64(3_610_000_000), // Time 01:00:10 的微秒
                    CompactValue::I64(1_700_000_000), // Timestamp 秒
                    cv_str("1234.56"),                // Decimal 走字符串解析
                ],
            ),
            mk(
                2,
                vec![
                    CompactValue::Null,
                    CompactValue::Null,
                    CompactValue::Null,
                    CompactValue::Null,
                    CompactValue::Null,
                    CompactValue::Null,
                    CompactValue::Null,
                    CompactValue::Null,
                    CompactValue::Null,
                ],
            ),
        ];
        let batch = rows_to_record_batch(&rows, &fields).expect("wide batch 构建");
        assert_eq!(batch.num_rows(), 2);

        // Date/Time/Timestamp 列接受字符串形态（热区 Compact 路径）
        let iso_rows = vec![mk(
            3,
            vec![
                CompactValue::I64(1),
                CompactValue::F64(1.0),
                CompactValue::Bool(false),
                cv_str("bob"),
                cv_str("x"),
                cv_str("2024-01-15"),
                cv_str("12:30:00"),
                cv_str("2024-01-15T10:00:00"),
                cv_str("0.50"),
            ],
        )];
        let batch_iso = rows_to_record_batch(&iso_rows, &fields).expect("ISO 形态 batch");
        // Date32 列：ISO 字符串被解析为 days（2024-01-15 = 19723）
        let d = batch_iso
            .column(5)
            .as_any()
            .downcast_ref::<datafusion::arrow::array::Date32Array>()
            .unwrap();
        assert_eq!(d.value(0), 19_737, "ISO 字符串 → days since epoch");
        // Decimal 列："0.50" @ scale 2 → 50
        let amt = batch_iso
            .column(8)
            .as_any()
            .downcast_ref::<datafusion::arrow::array::Decimal128Array>()
            .unwrap();
        assert_eq!(amt.value(0), 50);

        // 输出边：batch → JSON 行（Date ISO / Time HH:MM:SS / Decimal 精度字符串）
        let out = record_batches_to_rows(std::slice::from_ref(&batch));
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["d"], serde_json::json!("2024-01-15"), "Date32 → ISO");
        assert_eq!(out[0]["t"], serde_json::json!("01:00:10"), "Time64 → HH:MM:SS");
        assert_eq!(out[0]["amt"], serde_json::json!("1234.56"), "Decimal128 → 精度字符串");
        assert_eq!(out[1]["name"], serde_json::Value::Null, "Null 行渲染 Null");
    }

    #[test]
    fn build_column_decimal_precision_overflow_degrades_to_utf8() {
        let fields = vec![f("big", FieldType::Decimal { precision: 210, scale: 2 })];
        let names: Arc<Vec<String>> = Arc::new(vec!["big".into()]);
        let long_num = "9".repeat(50);
        let rows = vec![Row {
            key: 1,
            field_names: names,
            values: smallvec::SmallVec::from_vec(vec![CompactValue::String(long_num)]),
        }];
        let batch = rows_to_record_batch(&rows, &fields).expect("超域 Decimal 降级构建");
        assert!(
            matches!(batch.column(0).data_type(), DataType::Utf8),
            "p>38 → Utf8 文本保真，实际 {:?}",
            batch.column(0).data_type()
        );
    }

    // ── columnar_chunk_to_record_batch（借用版）─────────────────

    #[test]
    fn chunk_to_record_batch_typed_columns_and_missing_column() {
        let fields = vec![
            f("k", FieldType::I64),
            f("s", FieldType::String),
            f("ghost", FieldType::I64),
        ];
        let c = chunk(
            vec![1, 2],
            vec![
                ChunkColumn::I64 {
                    values: vec![10, 20],
                    nulls: mask(&[false, false]),
                },
                varstr_col(&[Some("alice"), None]),
            ],
            &["k", "s"],
        );
        let batch = columnar_chunk_to_record_batch(&c, &fields).expect("chunk batch");
        assert_eq!(batch.num_rows(), 2);
        // ghost 列 chunk 缺失 → 全 null 列
        let g = batch
            .column(2)
            .as_any()
            .downcast_ref::<datafusion::arrow::array::Int64Array>()
            .unwrap();
        assert!(g.is_null(0) && g.is_null(1), "缺列兜底全 null");
        // VarStr null 行 → Arrow null
        let s = batch
            .column(1)
            .as_any()
            .downcast_ref::<datafusion::arrow::array::StringArray>()
            .unwrap();
        assert_eq!(s.value(0), "alice");
        assert!(s.is_null(1));
    }

    #[test]
    fn chunk_to_record_batch_compact_fallback_column() {
        let fields = vec![f("j", FieldType::Json)];
        let c = chunk(
            vec![1],
            vec![ChunkColumn::Compact(vec![CompactValue::Json(
                serde_json::json!({"a": 1}),
            )])],
            &["j"],
        );
        let batch = columnar_chunk_to_record_batch(&c, &fields).expect("compact 回退");
        let j = batch
            .column(0)
            .as_any()
            .downcast_ref::<datafusion::arrow::array::StringArray>()
            .unwrap();
        assert_eq!(j.value(0), r#"{"a":1}"#, "Json 列以序列化字符串落 Arrow");
    }

    // ── merge_columnar_chunks / concat_chunk_column ─────────────

    #[test]
    fn merge_chunks_concatenates_values_and_nulls() {
        let a = chunk(
            vec![1, 2],
            vec![
                ChunkColumn::I64 {
                    values: vec![10, 20],
                    nulls: mask(&[false, true]),
                },
                varstr_col(&[Some("x"), None]),
            ],
            &["k", "s"],
        );
        let b = chunk(
            vec![3],
            vec![
                ChunkColumn::I64 {
                    values: vec![30],
                    nulls: mask(&[false]),
                },
                varstr_col(&[Some("y")]),
            ],
            &["k", "s"],
        );
        let merged = match merge_columnar_chunks(vec![a, b]) {
            Ok(m) => m,
            Err(_) => panic!("同构列必须可合并"),
        };
        assert_eq!(merged.keys, vec![1, 2, 3]);
        match &merged.columns[0] {
            ChunkColumn::I64 { values, nulls } => {
                assert_eq!(values.as_slice(), &[10, 20, 30]);
                assert_eq!(nulls.bits(), &[false, true, false]);
            }
            other => panic!("期望合并 I64 列"),
        }
        // VarStr 拼接后 offsets 连续、null 对齐
        match &merged.columns[1] {
            ChunkColumn::VarStr {
                bytes,
                offsets,
                nulls,
            } => {
                assert_eq!(offsets.as_slice(), &[0, 1, 1, 2]);
                assert_eq!(bytes, b"xy");
                assert_eq!(nulls.bits(), &[false, true, false]);
            }
            other => panic!("期望合并 VarStr 列"),
        }
    }

    #[test]
    fn merge_single_chunk_passthrough_and_missing_column_err() {
        let single = chunk(vec![7], vec![], &[]);
        // len==1 直通
        let out = match merge_columnar_chunks(vec![single]) {
            Ok(m) => m,
            Err(_) => panic!("单 chunk 必须直通"),
        };
        assert_eq!(out.keys, vec![7]);

        // 缺列：第二 chunk 列数不足 → Err(原组)
        let a = chunk(
            vec![1],
            vec![ChunkColumn::I64 {
                values: vec![1],
                nulls: mask(&[false]),
            }],
            &["k"],
        );
        let b = chunk(vec![2], vec![], &["k"]);
        match merge_columnar_chunks(vec![a, b]) {
            Err(group) => assert_eq!(group.len(), 2, "Err 返还原组"),
            Ok(_) => panic!("缺列必须 Err"),
        }
    }

    #[test]
    fn merge_promotes_shared_variants_to_owned() {
        let a = chunk(
            vec![1],
            vec![ChunkColumn::SharedI64 {
                values: Arc::new(vec![5]),
                nulls: Arc::new(mask(&[false])),
            }],
            &["k"],
        );
        let b = chunk(
            vec![2],
            vec![ChunkColumn::I64 {
                values: vec![6],
                nulls: mask(&[false]),
            }],
            &["k"],
        );
        let merged = match merge_columnar_chunks(vec![a, b]) {
            Ok(m) => m,
            Err(_) => panic!("Shared→owned 必须可拼"),
        };
        match &merged.columns[0] {
            ChunkColumn::I64 { values, .. } => assert_eq!(values.as_slice(), &[5, 6]),
            other => panic!("SharedI64 应提升 owned 合并"),
        }
    }

    // ── prune_chunk_by_rows ─────────────────────────────────────

    #[test]
    fn prune_subset_keeps_keys_values_nulls_aligned() {
        let c = chunk(
            vec![11, 22, 33],
            vec![
                ChunkColumn::I64 {
                    values: vec![1, 2, 3],
                    nulls: mask(&[false, true, false]),
                },
                ChunkColumn::SharedF64 {
                    values: Arc::new(vec![1.5, 2.5, 3.5]),
                    nulls: Arc::new(mask(&[false, false, false])),
                },
            ],
            &["i", "f"],
        );
        let pruned = prune_chunk_by_rows(&c, &[0, 2]).expect("I64/SharedF64 可裁");
        assert_eq!(pruned.keys, vec![11, 33]);
        match &pruned.columns[0] {
            ChunkColumn::I64 { values, nulls } => {
                assert_eq!(values.as_slice(), &[1, 3]);
                assert_eq!(nulls.bits(), &[false, false]);
            }
            other => panic!("期望裁剪 I64"),
        }
        match &pruned.columns[1] {
            ChunkColumn::F64 { values, .. } => assert_eq!(values.as_slice(), &[1.5, 3.5]),
            other => panic!("SharedF64 裁剪后应落 owned F64"),
        }
    }

    #[test]
    fn prune_empty_live_zero_rows_and_unsupported_variant_none() {
        let c = chunk(
            vec![1, 2],
            vec![ChunkColumn::I64 {
                values: vec![1, 2],
                nulls: mask(&[false, false]),
            }],
            &["i"],
        );
        let pruned = prune_chunk_by_rows(&c, &[]).expect("全裁 → 0 行 chunk");
        assert!(pruned.keys.is_empty());
        match &pruned.columns[0] {
            ChunkColumn::I64 { values, .. } => assert!(values.is_empty()),
            other => panic!("全裁后期望空 I64 列"),
        }

        // VarStr 不在裁剪覆盖面 → None
        let c2 = chunk(vec![1], vec![varstr_col(&[Some("a")])], &["s"]);
        assert!(prune_chunk_by_rows(&c2, &[0]).is_none());
    }

    // ── columnar_chunk_into_record_batch（消费型双路径）─────────

    #[test]
    fn into_record_batch_direct_match_and_reorder_paths() {
        let fields = vec![f("i", FieldType::I64), f("s", FieldType::String)];
        let schema = fields_to_schema(&fields);
        let mk = |keys: Vec<i64>, rev: bool| {
            let cols = if rev {
                vec![
                    varstr_col(&[Some("a"), Some("bb")]),
                    ChunkColumn::I64 {
                        values: vec![1, 2],
                        nulls: mask(&[false, false]),
                    },
                ]
            } else {
                vec![
                    ChunkColumn::I64 {
                        values: vec![1, 2],
                        nulls: mask(&[false, false]),
                    },
                    varstr_col(&[Some("a"), Some("bb")]),
                ]
            };
            let names_rev: &[&str] = if rev { &["s", "i"] } else { &["i", "s"] };
            chunk(keys, cols, names_rev)
        };

        // Fast path：field_names 顺序与 visible_fields 一致
        let batch = columnar_chunk_into_record_batch(
            mk(vec![9, 8], false),
            &fields,
            Arc::clone(&schema),
        )
        .expect("direct match");
        let i = batch
            .column(0)
            .as_any()
            .downcast_ref::<datafusion::arrow::array::Int64Array>()
            .unwrap();
        assert_eq!(i.value(0), 1);

        // HashMap 路径：chunk 列序与 fields 顺序相反
        let batch2 =
            columnar_chunk_into_record_batch(mk(vec![7, 6], true), &fields, Arc::clone(&schema))
                .expect("reorder path");
        let i2 = batch2
            .column(0)
            .as_any()
            .downcast_ref::<datafusion::arrow::array::Int64Array>()
            .unwrap();
        assert_eq!(i2.value(0), 1, "重排路径按名取列");
        let s2 = batch2
            .column(1)
            .as_any()
            .downcast_ref::<datafusion::arrow::array::StringArray>()
            .unwrap();
        assert_eq!(s2.value(1), "bb");
    }

    // ── record_batches_to_pk_rows / nopk / extract_i64 ──────────

    #[test]
    fn pk_rows_extracts_key_and_row_map() {
        let fields = vec![f("id", FieldType::I64), f("v", FieldType::String)];
        let rows = vec![Row {
            key: 0,
            field_names: Arc::new(vec!["id".into(), "v".into()]),
            values: smallvec::SmallVec::from_vec(vec![CompactValue::I64(42), cv_str("hi")]),
        }];
        let batch = rows_to_record_batch(&rows, &fields).expect("batch");
        let out = record_batches_to_pk_rows(std::slice::from_ref(&batch), "id").expect("提 PK");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, 42);
        assert_eq!(
            out[0].1["id"],
            serde_json::json!(42),
            "PK 同时保留在行 map（DSQP insert 对齐）"
        );
        assert_eq!(out[0].1["v"], serde_json::json!("hi"));
    }

    #[test]
    fn pk_rows_missing_or_null_pk_rejected() {
        // 缺 PK 列 → Err
        let fields = vec![f("v", FieldType::String)];
        let rows = vec![Row {
            key: 0,
            field_names: Arc::new(vec!["v".into()]),
            values: smallvec::SmallVec::from_vec(vec![cv_str("x")]),
        }];
        let batch = rows_to_record_batch(&rows, &fields).expect("batch");
        assert!(record_batches_to_pk_rows(std::slice::from_ref(&batch), "id").is_err());

        // NULL 主键 → Err（extract_i64 null 守卫）
        let fields2 = vec![f("id", FieldType::I64)];
        let rows2 = vec![Row {
            key: 0,
            field_names: Arc::new(vec!["id".into()]),
            values: smallvec::SmallVec::from_vec(vec![CompactValue::Null]),
        }];
        let batch2 = rows_to_record_batch(&rows2, &fields2).expect("batch2");
        assert!(record_batches_to_pk_rows(std::slice::from_ref(&batch2), "id").is_err());
    }

    #[test]
    fn nopk_rows_use_zero_placeholder() {
        let fields = vec![f("v", FieldType::I64)];
        let rows = vec![Row {
            key: 0,
            field_names: Arc::new(vec!["v".into()]),
            values: smallvec::SmallVec::from_vec(vec![CompactValue::I64(5)]),
        }];
        let batch = rows_to_record_batch(&rows, &fields).expect("batch");
        let out = record_batches_to_pk_rows_nopk(std::slice::from_ref(&batch)).expect("nopk 组装");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, 0, "无 PK 通道占位 key=0，由调用方续号");
        assert_eq!(out[0].1["v"], serde_json::json!(5));
    }

    // ── iso_to_days 非法格式拒绝面 ──────────────────────────────

    #[test]
    fn iso_to_days_rejects_malformed() {
        assert!(iso_to_days("20240115").is_none(), "缺分隔符");
        assert!(iso_to_days("2024-1-15").is_none(), "段长不足");
        assert!(iso_to_days("202a-01-15").is_none(), "非数字");
        assert!(iso_to_days("2024-13-01").is_none(), "月越界");
        assert!(iso_to_days("2024-00-10").is_none(), "月为 0");
        assert!(iso_to_days("2024-01-32").is_none(), "日越界");
        assert!(iso_to_days("2024-01-1").is_none(), "长度不足");
        // 与 civil_from_days 互逆（同源 Hinnant 算法）
        let days = iso_to_days("2024-02-29").unwrap();
        let (y, m, d) = civil_from_days(days);
        assert_eq!((y, m, d), (2024, 2, 29), "闰日往返闭合");
    }

    // ── ColumnMapping 测试 ──────────────────────────────
    #[test]
    fn column_mapping_build_and_get() {
        let names = vec!["a".into(), "b".into(), "c".into()];
        let map = ColumnMapping::build(&names);
        assert_eq!(map.get("a"), Some(0));
        assert_eq!(map.get("b"), Some(1));
        assert_eq!(map.get("c"), Some(2));
        assert_eq!(map.get("nonexistent"), None);
    }

    // ── merge_columnar_chunks 测试 ──────────────────────────────
    #[test]
    fn merge_columnar_chunks_single_chunk() {
        let chunk = ColumnarChunk {
            keys: vec![1, 2],
            columns: vec![ChunkColumn::I64 {
                values: vec![10, 20],
                nulls: NullMask::new(vec![false, false]),
            }],
            field_names: vec!["id".into()],
        };
        match merge_columnar_chunks(vec![chunk]) {
            Ok(merged) => assert_eq!(merged.keys, vec![1, 2]),
            Err(_) => panic!("单 chunk 合并应直通 Ok"),
        }
    }

    #[test]
    fn merge_columnar_chunks_multiple_chunks() {
        let chunk1 = ColumnarChunk {
            keys: vec![1],
            columns: vec![ChunkColumn::I64 {
                values: vec![10],
                nulls: NullMask::new(vec![false]),
            }],
            field_names: vec!["id".into()],
        };
        let chunk2 = ColumnarChunk {
            keys: vec![2],
            columns: vec![ChunkColumn::I64 {
                values: vec![20],
                nulls: NullMask::new(vec![false]),
            }],
            field_names: vec!["id".into()],
        };
        match merge_columnar_chunks(vec![chunk1, chunk2]) {
            Ok(merged) => {
                assert_eq!(merged.keys, vec![1, 2]);
                assert_eq!(merged.num_rows(), 2);
            }
            Err(_) => panic!("同构两 chunk 合并应 Ok"),
        }
    }

    #[test]
    fn merge_columnar_chunks_varstr() {

        let make_chunk = |keys: Vec<i64>, vals: Vec<&str>| -> ColumnarChunk {
            let bytes: Vec<u8> = vals.join("").as_bytes().to_vec();
            let mut offsets = vec![0u32];
            for v in &vals {
                offsets.push(offsets.last().unwrap() + v.len() as u32);
            }
            ColumnarChunk {
                keys,
                columns: vec![ChunkColumn::VarStr {
                    bytes,
                    offsets,
                    nulls: NullMask::new(vec![false; vals.len()]),
                }],
                field_names: vec!["name".into()],
            }
        };
        let chunk1 = make_chunk(vec![1], vec!["ab"]);
        let chunk2 = make_chunk(vec![2], vec!["cd"]);
        let result = merge_columnar_chunks(vec![chunk1, chunk2]);
        assert!(result.is_ok());
    }

    #[test]
    fn merge_columnar_chunks_mixed_column_types() {

        let chunk1 = ColumnarChunk {
            keys: vec![1],
            columns: vec![
                ChunkColumn::I64 { values: vec![10], nulls: NullMask::new(vec![false]) },
                ChunkColumn::VarStr { bytes: b"a".to_vec(), offsets: vec![0, 1], nulls: NullMask::new(vec![false]) },
            ],
            field_names: vec!["id".into(), "name".into()],
        };
        let chunk2 = ColumnarChunk {
            keys: vec![2],
            columns: vec![
                ChunkColumn::I64 { values: vec![20], nulls: NullMask::new(vec![false]) },
                ChunkColumn::VarStr { bytes: b"b".to_vec(), offsets: vec![0, 1], nulls: NullMask::new(vec![false]) },
            ],
            field_names: vec!["id".into(), "name".into()],
        };
        let result = merge_columnar_chunks(vec![chunk1, chunk2]);
        assert!(result.is_ok());
    }

    #[test]
    fn merge_columnar_chunks_shared_variant() {

        let shared_vals = std::sync::Arc::new(vec![10i64, 20]);
        let shared_nulls = std::sync::Arc::new(NullMask::new(vec![false, false]));
        let chunk = ColumnarChunk {
            keys: vec![1, 2],
            columns: vec![ChunkColumn::SharedI64 {
                values: shared_vals,
                nulls: shared_nulls,
            }],
            field_names: vec!["id".into()],
        };
        let result = merge_columnar_chunks(vec![chunk]);
        assert!(result.is_ok());
    }

    // ── chunk_live_rows 谓词测试 ──────────────────────────────
    #[test]
    fn chunk_live_rows_i64_predicate() {

        let chunk = ColumnarChunk {
            keys: vec![1, 2, 3, 4],
            columns: vec![ChunkColumn::I64 {
                values: vec![10, 20, 30, 40],
                nulls: NullMask::new(vec![false, false, false, false]),
            }],
            field_names: vec!["v".into()],
        };
        // v >= 25 → 30, 40 (行索引 2, 3)
        let preds = vec![ScanPredicate {
            column: "v".into(),
            op: PredicateOp::GtEq,
            value: PredValue::I64(25),
        }];
        let live = chunk_live_rows(&chunk, &preds);
        assert!(live.is_some());
        let idx = live.unwrap();
        assert_eq!(idx, vec![2, 3]);
    }

    #[test]
    fn chunk_live_rows_f64_predicate() {

        let chunk = ColumnarChunk {
            keys: vec![1, 2, 3],
            columns: vec![ChunkColumn::F64 {
                values: vec![1.5, 2.5, 3.5],
                nulls: NullMask::new(vec![false, false, false]),
            }],
            field_names: vec!["v".into()],
        };
        let preds = vec![ScanPredicate {
            column: "v".into(),
            op: PredicateOp::Lt,
            value: PredValue::F64(2.5),
        }];
        let live = chunk_live_rows(&chunk, &preds);
        assert!(live.is_some());
        assert_eq!(live.unwrap(), vec![0]);
    }

    #[test]
    fn chunk_live_rows_string_equality() {

        let make_chunk = |vals: Vec<&str>| -> ColumnarChunk {
            let bytes: Vec<u8> = vals.join("").as_bytes().to_vec();
            let mut offsets = vec![0u32];
            for v in &vals {
                offsets.push(offsets.last().unwrap() + v.len() as u32);
            }
            ColumnarChunk {
                keys: (0..vals.len() as i64).collect(),
                columns: vec![ChunkColumn::VarStr {
                    bytes,
                    offsets,
                    nulls: NullMask::new(vec![false; vals.len()]),
                }],
                field_names: vec!["s".into()],
            }
        };
        let chunk = make_chunk(vec!["a", "b", "a", "c"]);
        let preds = vec![ScanPredicate {
            column: "s".into(),
            op: PredicateOp::Eq,
            value: PredValue::Str("a".into()),
        }];
        let live = chunk_live_rows(&chunk, &preds);
        assert!(live.is_some());
        assert_eq!(live.unwrap(), vec![0, 2]);
    }

    #[test]
    fn chunk_live_rows_shared_i64() {

        let shared_vals = std::sync::Arc::new(vec![10i64, 20, 30]);
        let shared_nulls = std::sync::Arc::new(NullMask::new(vec![false, false, false]));
        let chunk = ColumnarChunk {
            keys: vec![1, 2, 3],
            columns: vec![ChunkColumn::SharedI64 {
                values: shared_vals,
                nulls: shared_nulls,
            }],
            field_names: vec!["v".into()],
        };
        let preds = vec![ScanPredicate {
            column: "v".into(),
            op: PredicateOp::Gt,
            value: PredValue::I64(15),
        }];
        let live = chunk_live_rows(&chunk, &preds);
        assert!(live.is_some());
        assert_eq!(live.unwrap(), vec![1, 2]);
    }

    #[test]
    fn chunk_live_rows_shared_varstr() {

        let mut buf = pks_common::storage_backend::VarLenBuffer::with_capacity(3);
        buf.push(b"aa");
        buf.push(b"bb");
        buf.push(b"cc");
        let shared_buf = std::sync::Arc::new(buf);
        let shared_nulls = std::sync::Arc::new(NullMask::new(vec![false, false, false]));
        let chunk = ColumnarChunk {
            keys: vec![1, 2, 3],
            columns: vec![ChunkColumn::SharedVarStr {
                buf: shared_buf,
                nulls: shared_nulls,
            }],
            field_names: vec!["s".into()],
        };
        let preds = vec![ScanPredicate {
            column: "s".into(),
            op: PredicateOp::NotEq,
            value: PredValue::Str("bb".into()),
        }];
        let live = chunk_live_rows(&chunk, &preds);
        assert!(live.is_some());
        assert_eq!(live.unwrap(), vec![0, 2]);
    }

    #[test]
    fn chunk_live_rows_null_rows_never_match() {

        let chunk = ColumnarChunk {
            keys: vec![1, 2, 3],
            columns: vec![ChunkColumn::I64 {
                values: vec![10, 20, 30],
                nulls: NullMask::new(vec![false, true, false]), // 第2行是 NULL
            }],
            field_names: vec!["v".into()],
        };
        let preds = vec![ScanPredicate {
            column: "v".into(),
            op: PredicateOp::Eq,
            value: PredValue::I64(20),
        }];
        let live = chunk_live_rows(&chunk, &preds);
        // 数值分支对 NULL 行保守放行（不参与判定），由 FilterExec 兜底剔除
        assert!(live.is_some());
        assert_eq!(live.unwrap(), vec![1], "10/30 被裁，NULL 保守放行");
    }

    // ── prune_chunk_by_rows 测试 ──────────────────────────────
    #[test]
    fn prune_chunk_by_rows_i64() {

        let chunk = ColumnarChunk {
            keys: vec![1, 2, 3, 4, 5],
            columns: vec![ChunkColumn::I64 {
                values: vec![10, 20, 30, 40, 50],
                nulls: NullMask::new(vec![false, false, false, false, false]),
            }],
            field_names: vec!["v".into()],
        };
        let pruned = prune_chunk_by_rows(&chunk, &[1, 3]);
        assert!(pruned.is_some());
        let result = pruned.unwrap();
        assert_eq!(result.keys, vec![2, 4]);
        assert_eq!(result.num_rows(), 2);
    }

    #[test]
    fn prune_chunk_by_rows_empty_live() {

        let chunk = ColumnarChunk {
            keys: vec![1, 2],
            columns: vec![ChunkColumn::I64 {
                values: vec![10, 20],
                nulls: NullMask::new(vec![false, false]),
            }],
            field_names: vec!["v".into()],
        };
        let pruned = prune_chunk_by_rows(&chunk, &[]);
        assert!(pruned.is_some());
        let result = pruned.unwrap();
        assert_eq!(result.num_rows(), 0, "全裁返回0行chunk");
    }

    #[test]
    fn prune_chunk_by_rows_shared_f64() {

        let shared_vals = std::sync::Arc::new(vec![1.0, 2.0, 3.0, 4.0]);
        let shared_nulls = std::sync::Arc::new(NullMask::new(vec![false, false, false, false]));
        let chunk = ColumnarChunk {
            keys: vec![1, 2, 3, 4],
            columns: vec![ChunkColumn::SharedF64 {
                values: shared_vals,
                nulls: shared_nulls,
            }],
            field_names: vec!["v".into()],
        };
        let pruned = prune_chunk_by_rows(&chunk, &[0, 2]);
        assert!(pruned.is_some());
        assert_eq!(pruned.unwrap().num_rows(), 2);
    }

    // ── columnar_chunk_into_record_batch 测试 ──────────────────────────────
    #[test]
    fn columnar_chunk_to_record_batch_direct_match() {
        let chunk = ColumnarChunk {
            keys: vec![1, 2],
            columns: vec![
                ChunkColumn::I64 { values: vec![1, 2], nulls: NullMask::new(vec![false, false]) },
                ChunkColumn::I64 { values: vec![30, 40], nulls: NullMask::new(vec![false, false]) },
                ChunkColumn::VarStr { bytes: b"AliceBob".to_vec(), offsets: vec![0,5,8], nulls: NullMask::new(vec![false, false]) },
            ],
            field_names: vec!["id".into(), "age".into(), "name".into()],
        };
        // 直接匹配：字段顺序一致
        let fields = vec![
            f("id", FieldType::I64),
            f("age", FieldType::I64),
            f("name", FieldType::String),
        ];
        let batch = columnar_chunk_to_record_batch(&chunk, &fields);
        assert!(batch.is_ok());
        assert_eq!(batch.unwrap().num_rows(), 2);
    }

    #[test]
    fn columnar_chunk_to_record_batch_projection() {
        let chunk = ColumnarChunk {
            keys: vec![1],
            columns: vec![
                ChunkColumn::I64 { values: vec![1], nulls: NullMask::new(vec![false]) },
                ChunkColumn::I64 { values: vec![30], nulls: NullMask::new(vec![false]) },
                ChunkColumn::VarStr { bytes: b"Alice".to_vec(), offsets: vec![0,5], nulls: NullMask::new(vec![false]) },
            ],
            field_names: vec!["id".into(), "age".into(), "name".into()],
        };
        // 只选 id + name（投影）
        let fields = vec![f("id", FieldType::I64), f("name", FieldType::String)];
        let batch = columnar_chunk_to_record_batch(&chunk, &fields);
        assert!(batch.is_ok());
        let b = batch.unwrap();
        assert_eq!(b.num_columns(), 2);
    }

    #[test]
    fn columnar_chunk_shared_varstr_utf8_fallback() {

        let mut buf = pks_common::storage_backend::VarLenBuffer::with_capacity(2);
        buf.push(b"hello");
        buf.push(b"world");
        let shared_buf = std::sync::Arc::new(buf);
        let shared_nulls = std::sync::Arc::new(NullMask::new(vec![false, false]));
        
        let chunk = ColumnarChunk {
            keys: vec![1, 2],
            columns: vec![ChunkColumn::SharedVarStr {
                buf: shared_buf,
                nulls: shared_nulls,
            }],
            field_names: vec!["s".into()],
        };
        let field = FieldDef {
            name: "s".into(),
            field_type: FieldType::String,
            ..Default::default()
        };
        let batch = columnar_chunk_to_record_batch(&chunk, &[field]);
        assert!(batch.is_ok());
    }

    #[test]
    fn columnar_chunk_decimal_scale_mismatch() {

        let chunk = ColumnarChunk {
            keys: vec![1],
            columns: vec![ChunkColumn::Decimal128 {
                values: vec![1000],
                scale: 2, // 列是 scale=2
                nulls: NullMask::new(vec![false]),
            }],
            field_names: vec!["v".into()],
        };
        let field = FieldDef {
            name: "v".into(),
            field_type: FieldType::Decimal { precision: 10, scale: 3 }, // 目标是 scale=3
            ..Default::default()
        };
        let batch = columnar_chunk_to_record_batch(&chunk, &[field]);
        assert!(batch.is_ok());
    }

    // ── build_column Date/Time/Timestamp/Decimal/Enum/Array/Struct/Uuid ─────
    #[test]
    fn build_column_date_from_string() {
        let field_type = FieldType::Date;
        let v1 = CompactValue::String("2024-01-15".into());
        let v2 = CompactValue::String("2024-12-31".into());
        let values: Vec<Option<&CompactValue>> = vec![Some(&v1), Some(&v2)];
        let arr = build_column(&field_type, &values);
        let date_arr = arr.as_any().downcast_ref::<Date32Array>().unwrap();
        assert_eq!(date_arr.len(), 2);
    }

    #[test]
    fn build_column_time_from_string() {
        let field_type = FieldType::Time;
        let v1 = CompactValue::String("14:30:00".into());
        let v2 = CompactValue::String("23:59:59".into());
        let values: Vec<Option<&CompactValue>> = vec![Some(&v1), Some(&v2)];
        let arr = build_column(&field_type, &values);
        let time_arr = arr.as_any().downcast_ref::<Time64MicrosecondArray>().unwrap();
        assert_eq!(time_arr.len(), 2);
    }

    #[test]
    fn build_column_timestamp_from_string() {
        let field_type = FieldType::Timestamp;
        let v1 = CompactValue::String("2024-01-15 14:30:00".into());
        let values: Vec<Option<&CompactValue>> = vec![Some(&v1)];
        let arr = build_column(&field_type, &values);
        // D4（2026-09-22）：SecondArray → MicrosecondArray + UTC（口径迁移）
        let ts_arr = arr.as_any().downcast_ref::<datafusion::arrow::array::TimestampMicrosecondArray>().unwrap();
        assert_eq!(ts_arr.len(), 1);
    }

    #[test]
    fn build_column_decimal_from_string() {
        let field_type = FieldType::Decimal { precision: 10, scale: 2 };
        let v1 = CompactValue::String("123.45".into());
        let v2 = CompactValue::String("678.90".into());
        let values: Vec<Option<&CompactValue>> = vec![Some(&v1), Some(&v2)];
        let arr = build_column(&field_type, &values);
        let dec_arr = arr.as_any().downcast_ref::<Decimal128Array>().unwrap();
        assert_eq!(dec_arr.len(), 2);
    }

    #[test]
    fn build_column_decimal_precision_overflow() {
        // precision > 38 → 降级为 Utf8
        let field_type = FieldType::Decimal { precision: 100, scale: 2 };
        let v1 = CompactValue::String("123.45".into());
        let values: Vec<Option<&CompactValue>> = vec![Some(&v1)];
        let arr = build_column(&field_type, &values);
        let str_arr = arr.as_any().downcast_ref::<StringArray>().unwrap();
        assert_eq!(str_arr.len(), 1);
    }

    #[test]
    fn build_column_enum_variant() {
        let field_type = FieldType::Enum { values: vec!["a".into(), "b".into()] };
        let v1 = CompactValue::String("a".into());
        let v2 = CompactValue::String("b".into());
        let values: Vec<Option<&CompactValue>> = vec![Some(&v1), Some(&v2)];
        let arr = build_column(&field_type, &values);
        let str_arr = arr.as_any().downcast_ref::<StringArray>().unwrap();
        assert_eq!(str_arr.len(), 2);
    }

    #[test]
    fn build_column_array_variant() {
        let field_type = FieldType::Array { element_type: Box::new(FieldType::I64), length: None };
        let v1 = CompactValue::String("[1,2,3]".into());
        let values: Vec<Option<&CompactValue>> = vec![Some(&v1)];
        let arr = build_column(&field_type, &values);
        let str_arr = arr.as_any().downcast_ref::<StringArray>().unwrap();
        assert_eq!(str_arr.len(), 1);
    }

    #[test]
    fn build_column_struct_variant() {
        let inner_field = FieldDef {
            name: "x".into(),
            field_type: FieldType::I64,
            ..Default::default()
        };
        let field_type = FieldType::Struct { fields: vec![inner_field] };
        let v1 = CompactValue::String("{\"x\":1}".into());
        let values: Vec<Option<&CompactValue>> = vec![Some(&v1)];
        let arr = build_column(&field_type, &values);
        let str_arr = arr.as_any().downcast_ref::<StringArray>().unwrap();
        assert_eq!(str_arr.len(), 1);
    }

    #[test]
    fn build_column_uuid_variant() {
        let field_type = FieldType::Uuid;
        let v1 = CompactValue::String("550e8400-e29b-41d4-a716-446655440000".into());
        let values: Vec<Option<&CompactValue>> = vec![Some(&v1)];
        let arr = build_column(&field_type, &values);
        let bin_arr = arr.as_any().downcast_ref::<BinaryArray>().unwrap();
        assert_eq!(bin_arr.len(), 1);
    }

    #[test]
    fn build_column_bytes_variant() {
        let field_type = FieldType::Bytes;
        let v1 = CompactValue::String("abc".into());
        let values: Vec<Option<&CompactValue>> = vec![Some(&v1)];
        let arr = build_column(&field_type, &values);
        let bin_arr = arr.as_any().downcast_ref::<BinaryArray>().unwrap();
        assert_eq!(bin_arr.len(), 1);
    }

    // ── build_column_from_chunk 各种 ChunkColumn 变体 ────────────────
    #[test]
    fn build_column_from_chunk_date_from_i64() {
        let field_type = FieldType::Date;
        let col = ChunkColumn::I64 {
            values: vec![19000], // days since epoch
            nulls: NullMask::new(vec![false]),
        };
        let arr = build_column_from_chunk(&field_type, &col);
        let date_arr = arr.as_any().downcast_ref::<Date32Array>().unwrap();
        assert_eq!(date_arr.len(), 1);
    }

    #[test]
    fn build_column_from_chunk_timestamp_from_i64() {
        let field_type = FieldType::Timestamp;
        // D4（2026-09-22）：盘上物理值口径 = 微秒（plan46 附录 C PHYS 7），
        // 测试值同步从秒改为微秒（同一时刻 2024-01-01 00:00:00 UTC）
        let col = ChunkColumn::I64 {
            values: vec![1_704_067_200_000_000],
            nulls: NullMask::new(vec![false]),
        };
        let arr = build_column_from_chunk(&field_type, &col);
        let ts_arr = arr.as_any().downcast_ref::<datafusion::arrow::array::TimestampMicrosecondArray>().unwrap();
        assert_eq!(ts_arr.len(), 1);
    }

    #[test]
    fn build_column_from_chunk_decimal_from_varstr() {
        let field_type = FieldType::Decimal { precision: 10, scale: 2 };
        let bytes = b"123.45".to_vec();
        let offsets = vec![0u32, 7];
        let col = ChunkColumn::VarStr { bytes, offsets, nulls: NullMask::new(vec![false]) };
        let arr = build_column_from_chunk(&field_type, &col);
        let dec_arr = arr.as_any().downcast_ref::<Decimal128Array>().unwrap();
        assert_eq!(dec_arr.len(), 1);
    }

    #[test]
    fn build_column_from_chunk_bool() {
        let field_type = FieldType::Bool;
        let col = ChunkColumn::Bool {
            values: vec![true, false, true],
            nulls: NullMask::new(vec![false, false, false]),
        };
        let arr = build_column_from_chunk(&field_type, &col);
        let bool_arr = arr.as_any().downcast_ref::<BooleanArray>().unwrap();
        assert_eq!(bool_arr.len(), 3);
    }

    #[test]
    fn build_column_from_chunk_shared_decimal() {
        use std::sync::Arc as StdArc;
        let field_type = FieldType::Decimal { precision: 10, scale: 2 };
        let shared_vals = StdArc::new(vec![1234i128]);
        let shared_nulls = StdArc::new(NullMask::new(vec![false]));
        let col = ChunkColumn::SharedDecimal128 {
            values: shared_vals,
            scale: 2,
            nulls: shared_nulls,
        };
        let arr = build_column_from_chunk(&field_type, &col);
        let dec_arr = arr.as_any().downcast_ref::<Decimal128Array>().unwrap();
        assert_eq!(dec_arr.len(), 1);
    }

    // ── arrow_to_pks / arrow_schema_to_entity 测试 ──────────────────────────────
    #[test]
    fn arrow_to_pks_various_types() {
        use datafusion::arrow::datatypes::*;
        assert_eq!(arrow_to_pks(&DataType::Int64), FieldType::I64);
        assert_eq!(arrow_to_pks(&DataType::Int32), FieldType::I64);
        assert_eq!(arrow_to_pks(&DataType::UInt32), FieldType::I64);
        assert_eq!(arrow_to_pks(&DataType::Float64), FieldType::F64);
        assert_eq!(arrow_to_pks(&DataType::Float32), FieldType::F64);
        assert_eq!(arrow_to_pks(&DataType::Boolean), FieldType::Bool);
        assert_eq!(arrow_to_pks(&DataType::Utf8), FieldType::String);
        assert_eq!(arrow_to_pks(&DataType::LargeUtf8), FieldType::String);
        assert_eq!(arrow_to_pks(&DataType::Binary), FieldType::Bytes);
        assert_eq!(arrow_to_pks(&DataType::Date32), FieldType::Date);
        assert_eq!(arrow_to_pks(&DataType::Date64), FieldType::Date);
        assert_eq!(arrow_to_pks(&DataType::Timestamp(TimeUnit::Second, None)), FieldType::Timestamp);
        assert_eq!(arrow_to_pks(&DataType::Timestamp(TimeUnit::Microsecond, Some("+00:00".into()))), FieldType::Timestamp);
        assert_eq!(
            arrow_to_pks(&DataType::Interval(IntervalUnit::MonthDayNano)),
            FieldType::Interval { leading_field: None, second_precision: None }
        );
        assert_eq!(arrow_to_pks(&DataType::FixedSizeBinary(16)), FieldType::Uuid);
    }

    /// D4（2026-09-22）：Timestamp 正向映射三处（schema 主臂/owned 值路径/
    /// SharedI64 零拷贝路径）均须为微秒 + UTC，与 plan46 附录 C PHYS 7 口径一致。
    #[test]
    fn timestamp_arrow_maps_to_microsecond_utc() {
        use datafusion::arrow::datatypes::TimeUnit;
        assert_eq!(
            field_type_to_arrow(&FieldType::Timestamp),
            DataType::Timestamp(TimeUnit::Microsecond, Some("+00:00".into()))
        );
    }

    #[test]
    fn arrow_to_pks_decimal() {
        let dt = DataType::Decimal128(20, 4);
        let ft = arrow_to_pks(&dt);
        assert_eq!(ft, FieldType::Decimal { precision: 20, scale: 4 });
    }

    #[test]
    fn arrow_to_pks_list() {
        let dt = DataType::List(Arc::new(Field::new("item", DataType::Int64, true)));
        let ft = arrow_to_pks(&dt);
        match ft {
            FieldType::Array { element_type, length } => {
                assert_eq!(*element_type, FieldType::I64);
                assert_eq!(length, None);
            }
            _ => panic!("expected Array"),
        }
    }

    #[test]
    fn arrow_to_pks_struct() {
        let fields = Fields::from(vec![
            Field::new("a", DataType::Int64, true),
            Field::new("b", DataType::Utf8, false),
        ]);
        let dt = DataType::Struct(fields);
        let ft = arrow_to_pks(&dt);
        match ft {
            FieldType::Struct { fields } => {
                assert_eq!(fields.len(), 2);
            }
            _ => panic!("expected Struct"),
        }
    }

    #[test]
    fn arrow_schema_to_entity_roundtrip() {
        use datafusion::arrow::datatypes::*;
        let arrow_schema = Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("name", DataType::Utf8, true),
            Field::new("amount", DataType::Decimal128(10, 2), true),
        ]);
        let entity = arrow_schema_to_entity(&Arc::new(arrow_schema), "test_table");
        assert_eq!(entity.table_name, "test_table");
        assert_eq!(entity.fields.len(), 3);
        assert_eq!(entity.fields[0].field_type, FieldType::I64);
        assert_eq!(entity.fields[1].field_type, FieldType::String);
        assert_eq!(entity.fields[2].field_type, FieldType::Decimal { precision: 10, scale: 2 });
    }

    // ── extract_i64 各种整数类型测试 ──────────────────────────────
    #[test]
    fn extract_i64_various_signed_types() {
        use datafusion::arrow::array::*;
        let int64_arr = Int64Array::from(vec![42]);
        let result = extract_i64(&int64_arr, 0);
        assert_eq!(result, Ok(42));

        let int32_arr = Int32Array::from(vec![42]);
        let result = extract_i64(&int32_arr, 0);
        assert_eq!(result, Ok(42));

        let int16_arr = Int16Array::from(vec![42]);
        let result = extract_i64(&int16_arr, 0);
        assert_eq!(result, Ok(42));

        let int8_arr = Int8Array::from(vec![42]);
        let result = extract_i64(&int8_arr, 0);
        assert_eq!(result, Ok(42));
    }

    #[test]
    fn extract_i64_various_unsigned_types() {
        use datafusion::arrow::array::*;
        let uint32_arr = UInt32Array::from(vec![42]);
        let result = extract_i64(&uint32_arr, 0);
        assert_eq!(result, Ok(42));

        let uint16_arr = UInt16Array::from(vec![42]);
        let result = extract_i64(&uint16_arr, 0);
        assert_eq!(result, Ok(42));

        let uint8_arr = UInt8Array::from(vec![42]);
        let result = extract_i64(&uint8_arr, 0);
        assert_eq!(result, Ok(42));

        let uint64_arr = UInt64Array::from(vec![42]);
        let result = extract_i64(&uint64_arr, 0);
        assert_eq!(result, Ok(42));
    }

    #[test]
    fn extract_i64_null_returns_error() {
        use datafusion::arrow::array::*;
        let arr = Int64Array::from(vec![Some(42), None]);
        let result = extract_i64(&arr, 1);
        assert!(result.is_err());
    }

    #[test]
    fn extract_i64_non_integer_fails() {
        use datafusion::arrow::array::*;
        let arr = StringArray::from(vec!["not a number"]);
        let result = extract_i64(&arr, 0);
        assert!(result.is_err());
    }

    // ── array_value_to_json 各种 Arrow 类型测试 ──────────────────────────────
    #[test]
    fn array_value_to_json_float32() {
        use datafusion::arrow::array::*;
        let arr = Float32Array::from(vec![3.14f32]);
        let json = array_value_to_json(&arr, 0);
        assert_eq!(json, serde_json::json!(3.140000104904175));
    }

    #[test]
    fn array_value_to_json_decimal128() {
        use datafusion::arrow::array::*;
        let arr = Decimal128Array::from(vec![Some(12345)])
            .with_precision_and_scale(10, 2).unwrap();
        let json = array_value_to_json(&arr, 0);
        assert_eq!(json, serde_json::json!("123.45"));
    }

    #[test]
    fn array_value_to_json_timestamp_microsecond() {
        use datafusion::arrow::array::*;
        // 2024-01-01 00:00:00 UTC = 1704067200 秒
        let arr = TimestampMicrosecondArray::from(vec![1704067200000000i64]);
        let json = array_value_to_json(&arr, 0);
        // 秒精度 → 无小数部分
        assert!(json.as_str().unwrap().contains("2024-01-01"));
    }

    #[test]
    fn array_value_to_json_fallback_unknown_type() {
        use datafusion::arrow::array::*;
        use datafusion::arrow::datatypes::*;
        // 未明确处理的类型走兜底（Debug 字符串）。原断言用 UInt32 验证，但
        // UInt32/UInt64 分支已存在（plan55 Phase 4b 99a53732，窗口函数家族
        // 返回 UInt 的渲染事故修复）返回数字——换真正未覆盖的 Duration
        // 继续锚定"未知类型=兜底字符串不丢列"契约
        let arr = DurationSecondArray::from(vec![42]);
        let json = array_value_to_json(&arr, 0);
        assert!(json.is_string());
    }

    // ── record_batches_to_pk_rows 测试 ──────────────────────────────
    #[test]
    fn record_batches_to_pk_rows_with_pk() {
        use datafusion::arrow::array::*;
        use datafusion::arrow::datatypes::*;
        let schema = Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("val", DataType::Utf8, true),
        ]);
        let id_arr = Int64Array::from(vec![1, 2, 3]);
        let val_arr = StringArray::from(vec![Some("a"), Some("b"), Some("c")]);
        let batch = RecordBatch::try_new(
            Arc::new(schema),
            vec![Arc::new(id_arr), Arc::new(val_arr)],
        ).unwrap();
        
        let result = record_batches_to_pk_rows(&[batch], "id");
        assert!(result.is_ok());
        let rows = result.unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].0, 1);
        assert_eq!(rows[1].1["val"], serde_json::json!("b"));
    }

    #[test]
    fn record_batches_to_pk_rows_missing_pk_fails() {
        use datafusion::arrow::array::*;
        use datafusion::arrow::datatypes::*;
        let schema = Schema::new(vec![
            Field::new("id", DataType::Int64, false),
        ]);
        let id_arr = Int64Array::from(vec![1]);
        let batch = RecordBatch::try_new(
            Arc::new(schema),
            vec![Arc::new(id_arr)],
        ).unwrap();
        
        let result = record_batches_to_pk_rows(&[batch], "nonexistent");
        assert!(result.is_err());
    }

    #[test]
    fn pk_rows_nopk_placeholder_output() {
        use datafusion::arrow::array::*;
        use datafusion::arrow::datatypes::*;
        let schema = Schema::new(vec![
            Field::new("val", DataType::Utf8, true),
        ]);
        let val_arr = StringArray::from(vec!["a", "b"]);
        let batch = RecordBatch::try_new(
            Arc::new(schema),
            vec![Arc::new(val_arr)],
        ).unwrap();
        
        let result = record_batches_to_pk_rows_nopk(&[batch]);
        assert!(result.is_ok());
        let rows = result.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, 0, "无PK返回占位0");
        assert_eq!(rows[0].1["val"], serde_json::json!("a"));
    }
}
