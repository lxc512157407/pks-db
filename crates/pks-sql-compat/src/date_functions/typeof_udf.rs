//! typeof UDF（DuckDB 口径，自 date_functions.rs 1:1 下沉）。


#[cfg(feature = "datafusion-integration")]
use datafusion::arrow::datatypes::{DataType, TimeUnit};
#[cfg(feature = "datafusion-integration")]
use datafusion::common::{DataFusionError, Result};
#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::{
    ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, Volatility,
};
#[cfg(feature = "datafusion-integration")]
use datafusion::scalar::ScalarValue;
#[cfg(feature = "datafusion-integration")]
use std::sync::Arc;

// Helper function to convert ColumnarValue to ScalarValue

use super::{to_scalar_value, to_columnar_value, exec_error, is_leap_year, MONTH_DAYS, month_last_day, days_since_epoch, target_days_to_ymd};

/// DuckDB `typeof(x)`：返回参数的 SQL 类型名。
///
/// DF 55 内置只有 `arrow_typeof`（输出 Arrow 类型名 `Int64`），DuckDB 口径是
/// SQL 名（`BIGINT`）且 `typeof` 这个函数名不存在。本 UDF 复用同款逻辑
/// （取输入 DataType），按 DuckDB 类型名映射输出（Int8→TINYINT、Utf8→VARCHAR、
/// List→`T[]` 等；未映射类型退回 Arrow 名——宽容口径，宁可给 Arrow 名不报错）。
#[cfg(feature = "datafusion-integration")]
pub fn typeof_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(typeof_udf_impl::TypeofUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod typeof_udf_impl {
    use super::*;
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl, Signature};

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct TypeofUdf {
        signature: Signature,
    }

    impl TypeofUdf {
        pub fn new() -> Self {
            TypeofUdf {
                signature: Signature::any(1, Volatility::Immutable),
            }
        }
    }

    /// Arrow DataType → DuckDB SQL 类型名（语料 pinned 口径）。
    /// Decimal(10,2) → DECIMAL(10,2)；List(Int64) → BIGINT[]；Struct → STRUCT(a BIGINT, ...)。
    fn duckdb_type_name(dt: &DataType) -> String {
        match dt {
            DataType::Boolean => "BOOLEAN".into(),
            DataType::Int8 => "TINYINT".into(),
            DataType::Int16 => "SMALLINT".into(),
            DataType::Int32 => "INTEGER".into(),
            DataType::Int64 => "BIGINT".into(),
            DataType::UInt8 => "UTINYINT".into(),
            DataType::UInt16 => "USMALLINT".into(),
            DataType::UInt32 => "UINTEGER".into(),
            DataType::UInt64 => "UBIGINT".into(),
            DataType::Float32 => "FLOAT".into(),
            DataType::Float64 => "DOUBLE".into(),
            DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View => "VARCHAR".into(),
            DataType::Binary | DataType::LargeBinary | DataType::BinaryView => "BLOB".into(),
            DataType::Date32 | DataType::Date64 => "DATE".into(),
            // MemTable 直查（read_csv UDTF 提升）路径：TIME 列 Time64(us)
            //（CTAS 链 FieldType 无 Time 变体，落 String——引擎类型系统差距挂账）
            DataType::Time64(TimeUnit::Microsecond) | DataType::Time32(TimeUnit::Second | TimeUnit::Millisecond) => {
                "TIME".into()
            }
            // DuckDB 推断型 timestamp 统一渲染无精度后缀（CSV 嗅探对拍实锤
            // test_type_detection：Second 精度 DuckDB 输出 TIMESTAMP 非
            // TIMESTAMP_S——后缀仅在显式 TIMESTAMP_S 类型声明时出现）
            DataType::Timestamp(_, _) => "TIMESTAMP".into(),
            DataType::Decimal128(p, s) => format!("DECIMAL({p},{s})"),
            DataType::List(f) => format!("{}[]", duckdb_type_name(f.data_type())),
            DataType::LargeList(f) => format!("{}[]", duckdb_type_name(f.data_type())),
            DataType::Struct(fields) => {
                let inner: Vec<String> = fields
                    .iter()
                    .map(|f| format!("{} {}", f.name(), duckdb_type_name(f.data_type())))
                    .collect();
                format!("STRUCT({})", inner.join(", "))
            }
            // 未映射类型退回 Arrow 名（宽容：给信息总比报错好）
            other => format!("{other}"),
        }
    }

    impl ScalarUDFImpl for TypeofUdf {
        fn name(&self) -> &str {
            "typeof"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }

        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let Some(arg) = args.args.first() else {
                return Err(DataFusionError::Execution("typeof requires 1 argument".into()));
            };
            let name = duckdb_type_name(&arg.data_type());
            Ok(ColumnarValue::Scalar(ScalarValue::from(name)))
        }
    }
}
