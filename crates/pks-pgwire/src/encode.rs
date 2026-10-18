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
