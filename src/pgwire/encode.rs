//! Arrow `RecordBatch` → PG wire 行编码。
//!
//! v1 全部走**文本格式**（`FieldFormat::Text`）——psql/psycopg/JDBC 对文本格式的
//! 兼容性最好（二进制格式各驱动实现参差），且无需处理端序。类型映射只影响
//! RowDescription 里的 OID（驱动据此决定客户端侧解析方式），数据本身统一
//! UTF-8 文本。
//!
//! 空值 → PG NULL，非空值 → 文本。

use std::sync::Arc;

use datafusion::arrow;
use datafusion::arrow::array::*;
use datafusion::arrow::datatypes::{DataType, SchemaRef};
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

/// Arrow schema → PG RowDescription 字段列表。
pub(crate) fn schema_to_field_infos(schema: &SchemaRef) -> Arc<Vec<FieldInfo>> {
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
                    FieldFormat::Text,
                )
            })
            .collect(),
    )
}

/// 单个非空 Arrow 值 → PG 文本表示（与 psql 显示格式对齐：bool 用 t/f）。
fn value_to_text(array: &dyn Array, dt: &DataType, row: usize) -> String {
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

/// 单条 Arrow 行 → `DataRow`（文本编码，NULL → PG NULL）。
fn encode_row(batch: &RecordBatch, row_idx: usize, encoder: &mut DataRowEncoder) -> PgWireResult<()> {
    let schema = batch.schema();
    for (col, field) in schema.fields().iter().enumerate() {
        let column = batch.column(col);
        if column.is_null(row_idx) {
            encoder.encode_field(&Option::<String>::None)?;
            continue;
        }
        let text = value_to_text(column, field.data_type(), row_idx);
        encoder.encode_field(&Some(text))?;
    }
    Ok(())
}

/// 一批 `RecordBatch` → `Vec<DataRow>`（全量物化；v1 无流式游标，结果集上限
/// 由 [`crate::pgwire::serve::PgWireConfig::max_rows`] 在调用方截断）。
pub(crate) fn record_batches_to_data_rows(
    batches: &[RecordBatch],
    schema: &SchemaRef,
    max_rows: usize,
) -> PgWireResult<Vec<pgwire::messages::data::DataRow>> {
    let fields = schema_to_field_infos(schema);
    let mut rows = Vec::new();
    for batch in batches {
        for row_idx in 0..batch.num_rows() {
            if rows.len() >= max_rows {
                return Ok(rows);
            }
            let mut encoder = DataRowEncoder::new(Arc::clone(&fields));
            encode_row(batch, row_idx, &mut encoder)?;
            rows.push(encoder.take_row());
        }
    }
    Ok(rows)
}
