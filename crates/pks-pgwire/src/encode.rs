//! Arrow `RecordBatch` → PG wire 行编码。
//!
//! 默认**文本格式**（`FieldFormat::Text`）——psql/psycopg/JDBC 对文本格式的
//! 兼容性最好。类型映射只影响 RowDescription 里的 OID（驱动据此决定客户端侧
//! 解析方式）。
//!
//! BATCH-111：**二进制格式按请求支持**——真实驱动（tokio-postgres/libpq 默认
//! 配置、pgjdbc）在扩展协议 Bind 里请求二进制结果（result format code 1），
//! 服务端必须按请求的格式编码 DataRow，否则驱动按大端二进制解析 UTF-8 文本
//! 必然失败（手写裸协议测试客户端从不请求二进制，此前测不出）。
//!
//! 空值 → PG NULL；非空值 → 文本或类型化二进制。

use std::sync::Arc;

use datafusion::arrow;
use datafusion::arrow::array::*;
use datafusion::arrow::datatypes::{DataType, SchemaRef, TimeUnit};
use datafusion::arrow::record_batch::RecordBatch;
use pgwire::api::results::{DataRowEncoder, FieldFormat, FieldInfo};
use pgwire::error::PgWireResult;
use postgres_types::Type as PgType;

/// Arrow `DataType` → PG 类型 OID。
///
/// 保守映射：未知/容器类型（List/Struct/Map…）全部降级 TEXT——客户端拿到文本
/// 自行解析，比错误的强类型 OID（驱动按 OID 强解码 → 崩）安全。
pub(crate) fn arrow_type_to_pg(dt: &DataType) -> PgType {
    use DataType::*;
    match dt {
        Boolean => PgType::BOOL,
        // PG INT2/INT4/INT8 三档；arrow i8/i16 值域完全落在 PG INT2/INT4 内
        Int8 | Int16 => PgType::INT2,
        Int32 => PgType::INT4,
        Int64 => PgType::INT8,
        UInt8 | UInt16 | UInt32 => PgType::OID,
        UInt64 => PgType::NUMERIC,
        Float16 | Float32 => PgType::FLOAT4,
        Float64 => PgType::FLOAT8,
        Decimal128(_, _) | Decimal256(_, _) => PgType::NUMERIC,
        Utf8 | LargeUtf8 => PgType::TEXT,
        Binary | LargeBinary => PgType::BYTEA,
        Date32 | Date64 => PgType::DATE,
        Time32(_) | Time64(_) => PgType::TIME,
        Timestamp(_, _) => PgType::TIMESTAMP,
        _ => PgType::TEXT,
    }
}

/// Arrow schema → PG RowDescription 字段列表（文本格式）。
pub(crate) fn schema_to_field_infos(schema: &SchemaRef) -> Arc<Vec<FieldInfo>> {
    field_infos_with_format(schema, FieldFormat::Text)
}

/// Arrow schema → PG RowDescription 字段列表（指定格式）。
/// BATCH-111：扩展协议 Bind 请求二进制结果时用 `FieldFormat::Binary`——
/// RowDescription 的 format 位与 DataRow 的实际编码必须一致，否则驱动按
/// 错误格式解码。
pub(crate) fn field_infos_with_format(
    schema: &SchemaRef,
    format: FieldFormat,
) -> Arc<Vec<FieldInfo>> {
    Arc::new(
        schema
            .fields()
            .iter()
            .map(|f| {
                FieldInfo::new(
                    f.name().clone(),
                    // table_id/column_id 留空：PKS 无固定 PG OID 空间
                    None,
                    None,
                    arrow_type_to_pg(f.data_type()),
                    format,
                )
            })
            .collect(),
    )
}

/// 单个非空 Arrow 值 → PG 文本表示（与 psql 显示格式对齐：bool 用 t/f）。
/// plan64：COPY TO STDOUT（copy_impl）复用本渲染器。
pub(crate) fn value_to_text(array: &dyn Array, dt: &DataType, row: usize) -> String {
    use arrow::datatypes::{
        Float32Type, Float64Type, Int16Type, Int32Type, Int64Type, Int8Type, UInt16Type,
        UInt32Type, UInt64Type, UInt8Type,
    };
    macro_rules! prim {
        ($ty:ty) => {
            array
                .as_any()
                .downcast_ref::<PrimitiveArray<$ty>>()
                .map(|a| a.value(row).to_string())
        };
    }
    match dt {
        DataType::Boolean => array
            .as_any()
            .downcast_ref::<BooleanArray>()
            .map(|a| if a.value(row) { "t" } else { "f" }.to_string()),
        DataType::Int8 => prim!(Int8Type),
        DataType::Int16 => prim!(Int16Type),
        DataType::Int32 => prim!(Int32Type),
        DataType::Int64 => prim!(Int64Type),
        DataType::UInt8 => prim!(UInt8Type),
        DataType::UInt16 => prim!(UInt16Type),
        DataType::UInt32 => prim!(UInt32Type),
        DataType::UInt64 => prim!(UInt64Type),
        DataType::Float16 => array
            .as_any()
            .downcast_ref::<Float16Array>()
            .map(|a| a.value(row).to_string()),
        DataType::Float32 => prim!(Float32Type),
        DataType::Float64 => prim!(Float64Type),
        DataType::Decimal128(_, _) => array
            .as_any()
            .downcast_ref::<Decimal128Array>()
            .map(|a| a.value(row).to_string()),
        DataType::Decimal256(_, _) => array
            .as_any()
            .downcast_ref::<Decimal256Array>()
            .map(|a| a.value(row).to_string()),
        DataType::Utf8 => array
            .as_any()
            .downcast_ref::<StringArray>()
            .map(|a| a.value(row).to_string()),
        DataType::LargeUtf8 => array
            .as_any()
            .downcast_ref::<LargeStringArray>()
            .map(|a| a.value(row).to_string()),
        // plan70 第二刀（2026-10-24）：数组列 PG 文本口径 `{a,b}`（花括号/
        // 逗号无空格/元素引号规则）——arrow ArrayFormatter 默认 `[a, b]` 与
        // PG array_out 不符（aggregates.slt:40 expected {hello,world} 实锚；
        // SLT runner 侧同款分派见 tests/slt_corpus_runner.rs 的 BoolStyle::Tf
        // 分支，两侧共用 pks-datafusion::arrow_conv::format_pg_array）。
        // 非 ListArray 形态（切不出 PG 数组文本）落回 formatter 兜底，
        // 不静默空串。FixedSizeList（向量列）不在本分支——PG vector 类型
        // 文本即 `[1,2,3]`，formatter 原样正确。
        DataType::List(_) => {
            let sliced = array.slice(row, 1);
            pks_datafusion::arrow_conv::format_pg_array(sliced.as_ref()).or_else(|| {
                arrow::util::display::ArrayFormatter::try_new(
                    array,
                    &arrow::util::display::FormatOptions::default(),
                )
                .ok()
                .map(|f| f.value(row).to_string())
            })
        }
        // 其余类型（时间/二进制/嵌套容器）统一走 arrow 的显示格式化兜底：
        // ArrayFormatter 对所有类型可用，输出与 DataFusion 打印一致
        _ => arrow::util::display::ArrayFormatter::try_new(
            array,
            &arrow::util::display::FormatOptions::default(),
        )
        .ok()
        .map(|f| f.value(row).to_string()),
    }
    .unwrap_or_default()
}

/// 该 Arrow 类型是否有二进制编码面（BATCH-111：整行格式判定用）。
/// 容器/Interval/Duration 无面——整行降级文本（诚实边界）。
pub(crate) fn value_to_binary_has_face(dt: &DataType) -> bool {
    matches!(
        dt,
        DataType::Boolean
            | DataType::Int8
            | DataType::Int16
            | DataType::Int32
            | DataType::Int64
            | DataType::UInt8
            | DataType::UInt16
            | DataType::UInt32
            | DataType::UInt64
            | DataType::Float16
            | DataType::Float32
            | DataType::Float64
            | DataType::Utf8
            | DataType::LargeUtf8
            | DataType::Binary
            | DataType::LargeBinary
            | DataType::Date32
            | DataType::Date64
            | DataType::Time32(_)
            | DataType::Time64(_)
            | DataType::Timestamp(_, _)
            | DataType::Decimal128(_, _)
    )
}

/// 单个非空 Arrow 值 → PG 二进制编码（BATCH-111）。
///
/// 覆盖服务端宣告的标量 OID 族（bool/int/float/text/bytea/date/time/
/// timestamp/numeric）——真实驱动（tokio-postgres/libpq 二进制模式）按
/// 宣告 OID 做大端二进制解码，文本字节流必然失败。
///
/// 二进制布局：
/// - bool 1B；int 大端补码；float IEEE754 大端位模式；
/// - text 原始 UTF-8 字节；bytea 原始字节；
/// - date = i32 天（PG 纪元 2000-01-01，arrow 纪元 1970-01-01 差 10957 天）；
/// - time = i64 微秒（当日零点起）；timestamp = i64 微秒
///   （2000-01-01 起，arrow 纪元差 946_684_800_000_000 µs）；
/// - numeric = PG Numeric 二进制（ndigits/weight/sign/dscale/base-10000 digits）。
///
/// 无二进制面的容器类型（List/Struct/Map/Duration/Interval）回 `None`，
/// 调用方整行降级文本（诚实边界）。
pub(crate) fn value_to_binary(
    array: &dyn Array,
    dt: &DataType,
    row: usize,
) -> Option<Vec<u8>> {
    use arrow::datatypes::{
        Float32Type, Float64Type, Int16Type, Int32Type, Int64Type, Int8Type, Time32MillisecondType,
        Time32SecondType, Time64MicrosecondType, Time64NanosecondType, TimestampMicrosecondType,
        TimestampMillisecondType, TimestampNanosecondType, TimestampSecondType, UInt16Type,
        UInt32Type, UInt64Type, UInt8Type,
    };
    macro_rules! prim {
        ($ty:ty) => {
            array
                .as_any()
                .downcast_ref::<PrimitiveArray<$ty>>()
                .map(|a| a.value(row).to_be_bytes().to_vec())
        };
    }
    /// PG 纪元（2000-01-01）与 Unix 纪元（1970-01-01）之差。
    const PG_EPOCH_DAYS: i32 = 10_957;
    const PG_EPOCH_MICROS: i64 = 946_684_800_000_000;
    match dt {
        DataType::Boolean => array
            .as_any()
            .downcast_ref::<BooleanArray>()
            .map(|a| vec![if a.value(row) { 1 } else { 0 }]),
        DataType::Int8 => prim!(Int8Type),
        DataType::Int16 => prim!(Int16Type),
        DataType::Int32 => prim!(Int32Type),
        DataType::Int64 => prim!(Int64Type),
        DataType::UInt8 => prim!(UInt8Type),
        DataType::UInt16 => prim!(UInt16Type),
        DataType::UInt32 => prim!(UInt32Type),
        DataType::UInt64 => {
            // 宣告 NUMERIC（arrow_type_to_pg）——按 numeric 二进制编码
            array
                .as_any()
                .downcast_ref::<UInt64Array>()
                .map(|a| numeric_binary(i128::from(a.value(row)), 0))
        }
        DataType::Float16 => array
            .as_any()
            .downcast_ref::<Float16Array>()
            .map(|a| f32::from(a.value(row)).to_bits().to_be_bytes().to_vec()),
        DataType::Float32 => array
            .as_any()
            .downcast_ref::<Float32Array>()
            .map(|a| a.value(row).to_bits().to_be_bytes().to_vec()),
        DataType::Float64 => array
            .as_any()
            .downcast_ref::<Float64Array>()
            .map(|a| a.value(row).to_bits().to_be_bytes().to_vec()),
        DataType::Utf8 => array
            .as_any()
            .downcast_ref::<StringArray>()
            .map(|a| a.value(row).as_bytes().to_vec()),
        DataType::LargeUtf8 => array
            .as_any()
            .downcast_ref::<LargeStringArray>()
            .map(|a| a.value(row).as_bytes().to_vec()),
        DataType::Binary => array
            .as_any()
            .downcast_ref::<BinaryArray>()
            .map(|a| a.value(row).to_vec()),
        DataType::LargeBinary => array
            .as_any()
            .downcast_ref::<LargeBinaryArray>()
            .map(|a| a.value(row).to_vec()),
        DataType::Date32 => array
            .as_any()
            .downcast_ref::<Date32Array>()
            .map(|a| (a.value(row) - PG_EPOCH_DAYS).to_be_bytes().to_vec()),
        DataType::Date64 => array
            .as_any()
            .downcast_ref::<Date64Array>()
            .map(|a| {
                // Date64 = 毫秒时间戳（UTC）→ 天
                let days = (a.value(row) / 86_400_000) as i32 - PG_EPOCH_DAYS;
                days.to_be_bytes().to_vec()
            }),
        DataType::Time32(TimeUnit::Second) => array
            .as_any()
            .downcast_ref::<PrimitiveArray<Time32SecondType>>()
            .map(|a| (i64::from(a.value(row)) * 1_000_000).to_be_bytes().to_vec()),
        DataType::Time32(TimeUnit::Millisecond) => array
            .as_any()
            .downcast_ref::<PrimitiveArray<Time32MillisecondType>>()
            .map(|a| (i64::from(a.value(row)) * 1000).to_be_bytes().to_vec()),
        DataType::Time64(TimeUnit::Microsecond) => array
            .as_any()
            .downcast_ref::<PrimitiveArray<Time64MicrosecondType>>()
            .map(|a| a.value(row).to_be_bytes().to_vec()),
        DataType::Time64(TimeUnit::Nanosecond) => array
            .as_any()
            .downcast_ref::<PrimitiveArray<Time64NanosecondType>>()
            .map(|a| (a.value(row) / 1000).to_be_bytes().to_vec()),
        DataType::Timestamp(TimeUnit::Second, _) => array
            .as_any()
            .downcast_ref::<PrimitiveArray<TimestampSecondType>>()
            .map(|a| {
                (a.value(row) * 1_000_000 - PG_EPOCH_MICROS)
                    .to_be_bytes()
                    .to_vec()
            }),
        DataType::Timestamp(TimeUnit::Millisecond, _) => array
            .as_any()
            .downcast_ref::<PrimitiveArray<TimestampMillisecondType>>()
            .map(|a| {
                (a.value(row) * 1000 - PG_EPOCH_MICROS)
                    .to_be_bytes()
                    .to_vec()
            }),
        DataType::Timestamp(TimeUnit::Microsecond, _) => array
            .as_any()
            .downcast_ref::<PrimitiveArray<TimestampMicrosecondType>>()
            .map(|a| (a.value(row) - PG_EPOCH_MICROS).to_be_bytes().to_vec()),
        DataType::Timestamp(TimeUnit::Nanosecond, _) => array
            .as_any()
            .downcast_ref::<PrimitiveArray<TimestampNanosecondType>>()
            .map(|a| (a.value(row) / 1000 - PG_EPOCH_MICROS).to_be_bytes().to_vec()),
        DataType::Decimal128(_, scale) => array
            .as_any()
            .downcast_ref::<Decimal128Array>()
            .map(|a| numeric_binary(a.value(row), (*scale).max(0) as u32)),
        _ => None,
    }
}

/// PG `numeric` 二进制编码（base-10000 数字组）。
///
/// 布局：int16 ndigits + int16 weight + uint16 sign（0 正 / 0x4000 负）
/// + int16 dscale + ndigits × int16 数字组。`v` 为按 `scale` 缩放后的整数
/// （真实值 = v / 10^scale）。
fn numeric_binary(v: i128, scale: u32) -> Vec<u8> {
    let neg = v < 0;
    let mut u = v.unsigned_abs();
    let mut digits_u32: Vec<u128> = Vec::new();

    // 小数部分：每 4 位一个 base-10000 组，按值的高位到低位
    let frac_groups = scale.div_ceil(4) as usize;
    let mut frac: Vec<u128> = vec![0; frac_groups];
    if frac_groups > 0 {
        // 进位基数 = 10^scale；小数部分按 4 位一组右对齐（不足补零）
        let divisor = 10u128.pow(scale);
        let frac_part = u % divisor;
        u /= divisor;
        let pad = 4 * frac_groups as u32 - scale;
        let frac_padded = frac_part * 10u128.pow(pad);
        for i in 0..frac_groups {
            let shift = 4 * (frac_groups - 1 - i) as u32;
            frac[i] = (frac_padded / 10u128.pow(shift)) % 10_000;
        }
    }
    // 整数部分：低到高取 base-10000 组，再反转
    let mut int_groups: Vec<u128> = Vec::new();
    while u > 0 {
        int_groups.push(u % 10_000);
        u /= 10_000;
    }
    int_groups.reverse();
    digits_u32.extend(int_groups.iter().copied());
    digits_u32.extend(frac.iter().copied());

    // weight = 首个整数组的幂次（无整数部分 = -1）
    let mut weight: i32 = if int_groups.is_empty() {
        -1
    } else {
        int_groups.len() as i32 - 1
    };
    // 去前导零组（weight 同步下降）
    while let Some(&d) = digits_u32.first() {
        if d == 0 {
            digits_u32.remove(0);
            weight -= 1;
        } else {
            break;
        }
    }
    // 去尾零组（dscale 保留显示 scale）
    while let Some(&d) = digits_u32.last() {
        if d == 0 {
            digits_u32.pop();
        } else {
            break;
        }
    }
    if digits_u32.is_empty() {
        weight = 0;
    }

    let mut out = Vec::with_capacity(8 + digits_u32.len() * 2);
    out.extend_from_slice(&(digits_u32.len() as i16).to_be_bytes());
    out.extend_from_slice(&(weight as i16).to_be_bytes());
    out.extend_from_slice(&(if neg { 0x4000u16 } else { 0u16 }).to_be_bytes());
    out.extend_from_slice(&(scale as i16).to_be_bytes());
    for d in digits_u32 {
        out.extend_from_slice(&(d as i16).to_be_bytes());
    }
    out
}

/// 单条 Arrow 行 → `DataRow`（按 `fields` 的 per-field format 编码：
/// 文本列走 `value_to_text`；二进制列走 `value_to_binary`。NULL → PG NULL）。
/// BATCH-111：格式与类型从 fields 显式传递——pgwire 的 DataRowEncoder.schema
/// 私有不可查，而 `encode_field` 的 String 分派不看类型；用
/// `encode_field_with_type_and_format` 传列格式，保证 RowDescription 宣告位
/// 与实际字节一致。
fn encode_row(
    batch: &RecordBatch,
    row_idx: usize,
    fields: &[FieldInfo],
    encoder: &mut DataRowEncoder,
) -> PgWireResult<()> {
    let schema = batch.schema();
    for (col, field) in schema.fields().iter().enumerate() {
        let column = batch.column(col);
        let fi = &fields[col];
        let pg_type = fi.datatype().clone();
        let format = fi.format();
        let opts = fi.format_options();
        if column.is_null(row_idx) {
            // NULL 与格式无关（-1 长度）
            encoder.encode_field_with_type_and_format(
                &Option::<String>::None,
                &pg_type,
                FieldFormat::Text,
                opts,
            )?;
            continue;
        }
        match format {
            FieldFormat::Binary => {
                if let Some(bin) = value_to_binary(column, field.data_type(), row_idx) {
                    encoder.encode_field_with_type_and_format(
                        &bin,
                        &pg_type,
                        FieldFormat::Binary,
                        opts,
                    )?;
                } else {
                    // 该类型无二进制面：整列保持文本（RowDescription 也同步
                    // 宣告文本——见 plan_and_execute_fmt 的列级判定）。
                    let text = value_to_text(column, field.data_type(), row_idx);
                    encoder.encode_field_with_type_and_format(
                        &text,
                        &pg_type,
                        FieldFormat::Text,
                        opts,
                    )?;
                }
            }
            FieldFormat::Text => {
                let text = value_to_text(column, field.data_type(), row_idx);
                encoder.encode_field_with_type_and_format(&text, &pg_type, FieldFormat::Text, opts)?;
            }
        }
    }
    Ok(())
}

/// 一批 `RecordBatch` → `Vec<DataRow>`（全量物化；v1 无流式游标，结果集上限
/// 由 [`crate::pgwire::serve::PgWireConfig::max_rows`] 在调用方截断）。
/// 文本格式（简单查询 / 未请求二进制的扩展查询）。
pub(crate) fn record_batches_to_data_rows(
    batches: &[RecordBatch],
    schema: &SchemaRef,
    max_rows: usize,
) -> PgWireResult<Vec<pgwire::messages::data::DataRow>> {
    record_batches_to_data_rows_fmt(batches, schema, max_rows, FieldFormat::Text)
}

/// `record_batches_to_data_rows` 的格式参数化版（BATCH-111：扩展协议 Bind
/// 请求二进制结果时走 Binary——驱动按大端二进制解析，文本字节流必然失败）。
pub(crate) fn record_batches_to_data_rows_fmt(
    batches: &[RecordBatch],
    schema: &SchemaRef,
    max_rows: usize,
    format: FieldFormat,
) -> PgWireResult<Vec<pgwire::messages::data::DataRow>> {
    let fields = field_infos_with_format(schema, format);
    let mut rows = Vec::new();
    for batch in batches {
        for row_idx in 0..batch.num_rows() {
            if rows.len() >= max_rows {
                return Ok(rows);
            }
            let mut encoder = DataRowEncoder::new(Arc::clone(&fields));
            encode_row(batch, row_idx, &fields, &mut encoder)?;
            rows.push(encoder.take_row());
        }
    }
    Ok(rows)
}

// ============================================================================
// plan41 §11.18 第二轮：encode 层属性测试（追加于文件尾，不触碰既有行）
//
// 属性面：
// 1. arrow_type_to_pg 类型映射确定性 + 标量数值不降级 TEXT（驱动按 OID 强解码）
// 2. value_to_text 数值文本保真：i64/f64 文本表示可无损 parse 回原值
// 3. value_to_text UTF-8 零转换透传
// 4. record_batches_to_data_rows 行数守恒 + max_rows 截断单调
// ============================================================================
#[cfg(all(test, feature = "pg-wire"))]
mod encode_proptests {
    use super::*;
    use arrow::array::{ArrayRef, BooleanArray, Float64Array, Int64Array, StringArray};
    use arrow::datatypes::{Field, Schema};
    use proptest::prelude::*;

    proptest! {
        /// 属性 1：类型映射确定性 + 标量数值不降级
        #[test]
        fn prop_type_mapping_scalar_never_text(_v in proptest::num::i64::ANY) {
            for dt in [
                DataType::Boolean, DataType::Int8, DataType::Int16, DataType::Int32,
                DataType::Int64, DataType::Float32, DataType::Float64,
                DataType::Utf8, DataType::Date32,
            ] {
                prop_assert_eq!(arrow_type_to_pg(&dt), arrow_type_to_pg(&dt));
            }
            prop_assert_ne!(arrow_type_to_pg(&DataType::Int64), PgType::TEXT);
            prop_assert_ne!(arrow_type_to_pg(&DataType::Float64), PgType::TEXT);
            prop_assert_ne!(arrow_type_to_pg(&DataType::Boolean), PgType::TEXT);
            prop_assert_eq!(arrow_type_to_pg(&DataType::Int64), PgType::INT8);
            prop_assert_eq!(arrow_type_to_pg(&DataType::Float64), PgType::FLOAT8);
            prop_assert_eq!(arrow_type_to_pg(&DataType::Utf8), PgType::TEXT);
            // 未知容器类型保守降级 TEXT
            prop_assert_eq!(
                arrow_type_to_pg(&DataType::List(Arc::new(Field::new("i", DataType::Int64, true)))),
                PgType::TEXT
            );
        }

        /// 属性 2：i64 文本保真
        #[test]
        fn prop_int64_text_roundtrip(v in proptest::num::i64::ANY) {
            let arr = Int64Array::from(vec![Some(v)]);
            let text = value_to_text(&arr, &DataType::Int64, 0);
            prop_assert_eq!(text.parse::<i64>(), Ok(v), "i64 text must roundtrip");
        }

        /// 属性 2b：f64 文本保真（有限值）
        #[test]
        fn prop_f64_text_roundtrip(v in proptest::num::f64::NORMAL) {
            let arr = Float64Array::from(vec![Some(v)]);
            let text = value_to_text(&arr, &DataType::Float64, 0);
            let parsed = text.parse::<f64>().unwrap_or(f64::NAN);
            prop_assert!(
                parsed == v || (parsed - v).abs() <= f64::EPSILON * v.abs().max(1.0),
                "f64 text must roundtrip: {v} -> {text}"
            );
        }

        /// 属性 3：UTF-8 零转换透传
        #[test]
        fn prop_utf8_passthrough(s in "[\\x20-\\x7e\\u{4e00}-\\u{9fff}]{0,20}") {
            let arr = StringArray::from(vec![Some(s.clone())]);
            let text = value_to_text(&arr, &DataType::Utf8, 0);
            prop_assert_eq!(text, s);
        }
    }

    /// 属性 4：行数守恒 + max_rows 截断单调
    #[test]
    fn row_count_and_max_rows_truncation() {
        let schema = Arc::new(Schema::new(vec![Field::new("v", DataType::Int64, true)]));
        let make_batch = |n: i64| -> RecordBatch {
            let values: Vec<Option<i64>> = (0..n).map(|i| Some(i)).collect();
            let col: ArrayRef = Arc::new(Int64Array::from(values));
            RecordBatch::try_new(schema.clone(), vec![col]).unwrap()
        };
        let batches = vec![make_batch(7), make_batch(5)];

        let all = record_batches_to_data_rows(&batches, &schema, usize::MAX).unwrap();
        assert_eq!(all.len(), 12, "row count must equal sum of batch rows");

        for cap in [0usize, 1, 3, 12, 20] {
            let rows = record_batches_to_data_rows(&batches, &schema, cap).unwrap();
            assert!(rows.len() <= cap, "cap {cap} violated: {}", rows.len());
        }
        let capped = record_batches_to_data_rows(&batches, &schema, 4).unwrap();
        assert_eq!(capped.len(), 4, "cap 4 must yield exactly 4");
    }

    /// 布尔 PG 文本惯例：true→"t" / false→"f"
    #[test]
    fn boolean_pg_text_convention() {
        let arr = BooleanArray::from(vec![Some(true), Some(false)]);
        assert_eq!(value_to_text(&arr, &DataType::Boolean, 0), "t");
        assert_eq!(value_to_text(&arr, &DataType::Boolean, 1), "f");
    }

    /// plan70 第二刀：数组列 PG 文本口径 `{hello,world}`（非 arrow 默认
    /// `[hello, world]`；aggregates.slt:40 实锚）——与 runner 侧
    /// （BoolStyle::Tf 分支）共用 format_pg_array，两侧口径一致。
    #[test]
    fn list_column_pg_array_text() {
        use arrow::array::builder::ListBuilder;
        use arrow::array::StringBuilder;
        let mut b = ListBuilder::new(StringBuilder::new());
        b.values().append_value("hello");
        b.values().append_value("world");
        b.append(true);
        let arr = b.finish();
        let dt = DataType::List(Arc::new(Field::new("item", DataType::Utf8, true)));
        assert_eq!(value_to_text(&arr, &dt, 0), "{hello,world}");
    }

    /// NULL 行编码不 panic 且行数正确（NULL → PG NULL 短路路径）
    #[test]
    fn null_values_encode_as_pg_null() {
        let schema = Arc::new(Schema::new(vec![Field::new("v", DataType::Int64, true)]));
        let col: ArrayRef = Arc::new(Int64Array::from(vec![None::<i64>, Some(42)]));
        let batch = RecordBatch::try_new(schema.clone(), vec![col]).unwrap();
        let rows = record_batches_to_data_rows(&[batch], &schema, 10).unwrap();
        assert_eq!(rows.len(), 2);
    }
}

#[cfg(test)]
mod encode_type_mapping_tests {
    use super::*;

    #[test]
    fn numeric_family_mapping() {
        assert_eq!(arrow_type_to_pg(&DataType::Boolean), PgType::BOOL);
        assert_eq!(arrow_type_to_pg(&DataType::Int8), PgType::INT2);
        assert_eq!(arrow_type_to_pg(&DataType::Int16), PgType::INT2);
        assert_eq!(arrow_type_to_pg(&DataType::Int32), PgType::INT4);
        assert_eq!(arrow_type_to_pg(&DataType::Int64), PgType::INT8);
        assert_eq!(arrow_type_to_pg(&DataType::UInt32), PgType::OID);
        assert_eq!(arrow_type_to_pg(&DataType::UInt64), PgType::NUMERIC);
        assert_eq!(arrow_type_to_pg(&DataType::Float32), PgType::FLOAT4);
        assert_eq!(arrow_type_to_pg(&DataType::Float64), PgType::FLOAT8);
    }

    #[test]
    fn temporal_and_binary_mapping() {
        assert_eq!(arrow_type_to_pg(&DataType::Utf8), PgType::TEXT);
        assert_eq!(arrow_type_to_pg(&DataType::LargeUtf8), PgType::TEXT);
        assert_eq!(arrow_type_to_pg(&DataType::Binary), PgType::BYTEA);
        assert_eq!(arrow_type_to_pg(&DataType::Date32), PgType::DATE);
        assert_eq!(arrow_type_to_pg(&DataType::Time64(arrow::datatypes::TimeUnit::Microsecond)), PgType::TIME);
    }

    #[test]
    fn containers_fallback_to_text() {
        // 保守降级：容器类型 TEXT（驱动强解码崩溃防护）
        let list = DataType::List(std::sync::Arc::new(arrow::datatypes::Field::new("item", DataType::Int32, true)));
        assert_eq!(arrow_type_to_pg(&list), PgType::TEXT, "List 降 TEXT");
        let struct_t = DataType::Struct(arrow::datatypes::Fields::from(vec![
            arrow::datatypes::Field::new("a", DataType::Int32, true),
        ]));
        assert_eq!(arrow_type_to_pg(&struct_t), PgType::TEXT, "Struct 降 TEXT");
    }

    #[test]
    fn decimal_maps_numeric() {
        assert_eq!(
            arrow_type_to_pg(&DataType::Decimal128(38, 10)),
            PgType::NUMERIC
        );
    }

    #[test]
    fn schema_to_field_infos_names_and_types() {
        use arrow::datatypes::{Field, Schema};
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("name", DataType::Utf8, true),
        ]));
        let infos = schema_to_field_infos(&schema);
        assert_eq!(infos.len(), 2);
        assert_eq!(infos[0].name(), "id");
        assert_eq!(infos[1].name(), "name");
    }
}

// ===== BATCH-111：PG 二进制编码单测 =====
#[cfg(test)]
mod binary_encode_tests {
    use super::*;
    use arrow::array::*;
    use arrow::datatypes::Schema;

    fn batch_with(col: ArrayRef, dt: DataType) -> (RecordBatch, Arc<Vec<FieldInfo>>) {
        let field = arrow::datatypes::Field::new("c", dt, true);
        let schema = Arc::new(Schema::new(vec![field.clone()]));
        let b = RecordBatch::try_new(schema.clone(), vec![col]).unwrap();
        let infos = field_infos_with_format(&schema, FieldFormat::Binary);
        (b, infos)
    }

    /// numeric 二进制布局：123.45 → ndigits=2, weight=0, sign=0, dscale=2,
    /// digits [123, 4500]（base-10000）。
    #[test]
    fn numeric_binary_layout_positive() {
        let v = numeric_binary(12345, 2);
        assert_eq!(&v[0..2], &2i16.to_be_bytes(), "ndigits");
        assert_eq!(&v[2..4], &0i16.to_be_bytes(), "weight");
        assert_eq!(&v[4..6], &0u16.to_be_bytes(), "sign");
        assert_eq!(&v[6..8], &2i16.to_be_bytes(), "dscale");
        assert_eq!(&v[8..10], &123i16.to_be_bytes(), "digit0");
        assert_eq!(&v[10..12], &4500i16.to_be_bytes(), "digit1");
    }

    #[test]
    fn numeric_binary_negative_and_zero() {
        let v = numeric_binary(-1, 0);
        assert_eq!(&v[4..6], &0x4000u16.to_be_bytes(), "negative sign");
        assert_eq!(&v[0..2], &1i16.to_be_bytes(), "ndigits=1");
        assert_eq!(&v[8..10], &1i16.to_be_bytes(), "digit 1");
        let z = numeric_binary(0, 3);
        assert_eq!(&z[0..2], &0i16.to_be_bytes(), "zero ndigits");
        assert_eq!(&z[6..8], &3i16.to_be_bytes(), "zero keeps dscale");
    }

    /// INT8 二进制 = 8 字节大端；Text = 原始 UTF-8；Date32 换算 PG 纪元。
    #[test]
    fn scalar_binary_faces() {
        let arr: ArrayRef = Arc::new(Int64Array::from(vec![2i64]));
        let (b, _) = batch_with(arr, DataType::Int64);
        assert_eq!(
            value_to_binary(b.column(0), &DataType::Int64, 0),
            Some(2i64.to_be_bytes().to_vec())
        );
        let arr: ArrayRef = Arc::new(StringArray::from(vec!["bob"]));
        let (b, _) = batch_with(arr, DataType::Utf8);
        assert_eq!(
            value_to_binary(b.column(0), &DataType::Utf8, 0),
            Some(b"bob".to_vec())
        );
        // 1970-01-01 = 0（arrow 纪元）→ PG 纪元 -10957 天
        let arr: ArrayRef = Arc::new(Date32Array::from(vec![0]));
        let (b, _) = batch_with(arr, DataType::Date32);
        assert_eq!(
            value_to_binary(b.column(0), &DataType::Date32, 0),
            Some((-10957i32).to_be_bytes().to_vec())
        );
    }

    /// 整行二进制编码：两列（INT8 + TEXT）逐值可解析。
    #[test]
    fn encode_row_binary_end_to_end() {
        let id: ArrayRef = Arc::new(Int64Array::from(vec![2i64]));
        let name: ArrayRef = Arc::new(StringArray::from(vec!["bob"]));
        let schema = Arc::new(Schema::new(vec![
            arrow::datatypes::Field::new("id", DataType::Int64, true),
            arrow::datatypes::Field::new("name", DataType::Utf8, true),
        ]));
        let batch = RecordBatch::try_new(schema.clone(), vec![id, name]).unwrap();
        let rows = record_batches_to_data_rows_fmt(
            std::slice::from_ref(&batch),
            &schema,
            10,
            FieldFormat::Binary,
        )
        .unwrap();
        // DataRow::data = [int32 len 8][2i64 BE][int32 len 3]["bob"]
        let bytes = &rows[0].data;
        assert_eq!(&bytes[0..4], &8i32.to_be_bytes());
        assert_eq!(&bytes[4..12], &2i64.to_be_bytes());
        assert_eq!(&bytes[12..16], &3i32.to_be_bytes());
        assert_eq!(&bytes[16..19], b"bob");
    }
}
