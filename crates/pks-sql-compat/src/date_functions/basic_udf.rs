//! 基础日期 UDF（自 date_functions.rs 1:1 下沉）：now/current_date/date_add/date_sub/date_format。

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

#[cfg(feature = "datafusion-integration")]
use super::core::{current_date_impl, date_add_impl, date_format_impl, date_sub_impl, now_impl};

// DataFusion UDF 创建函数 - 用于注册到 SessionContext
#[cfg(feature = "datafusion-integration")]
pub fn now_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(now_udf_impl::NowUdf::new())
}

#[cfg(feature = "datafusion-integration")]
pub(crate) use crate::date_functions::{
    days_since_epoch, exec_error, is_leap_year, month_last_day, target_days_to_ymd,
    to_columnar_value, to_scalar_value, MONTH_DAYS,
};

mod now_udf_impl {
    use super::*;
    use datafusion::common::{DataFusionError, Result};
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl, Signature};

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct NowUdf {
        signature: Signature,
    }

    impl NowUdf {
        pub fn new() -> Self {
            NowUdf {
                signature: Signature::exact(vec![], Volatility::Volatile),
            }
        }
    }

    impl ScalarUDFImpl for NowUdf {
        fn name(&self) -> &str {
            "now"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Timestamp(TimeUnit::Second, None))
        }

        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let args_vec = args
                .args
                .iter()
                .map(to_scalar_value)
                .collect::<Result<Vec<_>>>()?;
            match now_impl(&args_vec) {
                Ok(v) => Ok(to_columnar_value(v)),
                Err(e) => Err(DataFusionError::Execution(e.to_string())),
            }
        }
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn current_date_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(current_date_udf_impl::CurrentDateUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod current_date_udf_impl {
    use super::*;
    use datafusion::common::{DataFusionError, Result};
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl, Signature};

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct CurrentDateUdf {
        signature: Signature,
    }

    impl CurrentDateUdf {
        pub fn new() -> Self {
            CurrentDateUdf {
                signature: Signature::exact(vec![], Volatility::Volatile),
            }
        }
    }

    impl ScalarUDFImpl for CurrentDateUdf {
        fn name(&self) -> &str {
            "current_date"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }

        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let args_vec = args
                .args
                .iter()
                .map(to_scalar_value)
                .collect::<Result<Vec<_>>>()?;
            match current_date_impl(&args_vec) {
                Ok(v) => Ok(to_columnar_value(v)),
                Err(e) => Err(DataFusionError::Execution(e.to_string())),
            }
        }
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn date_add_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(date_add_udf_impl::DateAddUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod date_add_udf_impl {
    use super::*;
    use datafusion::common::{DataFusionError, Result};
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl, Signature};

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct DateAddUdf {
        signature: Signature,
    }

    impl DateAddUdf {
        pub fn new() -> Self {
            DateAddUdf {
                signature: Signature::exact(
                    vec![DataType::Utf8, DataType::Utf8],
                    Volatility::Immutable,
                ),
            }
        }
    }

    impl ScalarUDFImpl for DateAddUdf {
        fn name(&self) -> &str {
            "date_add"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }

        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let args_vec = args
                .args
                .iter()
                .map(to_scalar_value)
                .collect::<Result<Vec<_>>>()?;
            match date_add_impl(&args_vec) {
                Ok(v) => Ok(to_columnar_value(v)),
                Err(e) => Err(DataFusionError::Execution(e.to_string())),
            }
        }
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn date_sub_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(date_sub_udf_impl::DateSubUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod date_sub_udf_impl {
    use super::*;
    use datafusion::common::{DataFusionError, Result};
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl, Signature};

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct DateSubUdf {
        signature: Signature,
    }

    impl DateSubUdf {
        pub fn new() -> Self {
            DateSubUdf {
                signature: Signature::exact(
                    vec![DataType::Utf8, DataType::Utf8],
                    Volatility::Immutable,
                ),
            }
        }
    }

    impl ScalarUDFImpl for DateSubUdf {
        fn name(&self) -> &str {
            "date_sub"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }

        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let args_vec = args
                .args
                .iter()
                .map(to_scalar_value)
                .collect::<Result<Vec<_>>>()?;
            match date_sub_impl(&args_vec) {
                Ok(v) => Ok(to_columnar_value(v)),
                Err(e) => Err(DataFusionError::Execution(e.to_string())),
            }
        }
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn date_format_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(date_format_udf_impl::DateFormatUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod date_format_udf_impl {
    use super::*;
    use datafusion::common::{DataFusionError, Result};
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl, Signature};

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct DateFormatUdf {
        signature: Signature,
    }

    impl DateFormatUdf {
        pub fn new() -> Self {
            DateFormatUdf {
                signature: Signature::exact(
                    vec![DataType::Utf8, DataType::Utf8],
                    Volatility::Immutable,
                ),
            }
        }
    }

    impl ScalarUDFImpl for DateFormatUdf {
        fn name(&self) -> &str {
            "date_format"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }

        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let args_vec = args
                .args
                .iter()
                .map(to_scalar_value)
                .collect::<Result<Vec<_>>>()?;
            match date_format_impl(&args_vec) {
                Ok(v) => Ok(to_columnar_value(v)),
                Err(e) => Err(DataFusionError::Execution(e.to_string())),
            }
        }
    }
}

// ── plan64 日期批续：PG isfinite（date/timestamp 无穷判定）──
// 语料锚 date.slt:876 `isfinite('infinity'::date)=f / isfinite('today'::date)=t`。
// 哨兵口径与 parse_pg_date_literal / insert_main ±infinity 哨兵一致：
// date = Date32 天数 i32::MAX/MIN 邻域（chrono 域端点 262142-12-31 →
// i32 域内且正常数据不可达）；timestamp = µs i64::MAX/MIN（写入侧哨兵）。
#[cfg(feature = "datafusion-integration")]
pub fn isfinite_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(isfinite_udf_impl::IsFiniteUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod isfinite_udf_impl {
    use super::*;
    use datafusion::common::{DataFusionError, Result};
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl, Signature};
    use datafusion::scalar::ScalarValue;

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct IsFiniteUdf {
        signature: Signature,
    }

    impl IsFiniteUdf {
        pub fn new() -> Self {
            IsFiniteUdf {
                // date 与 timestamp 两形态都可收（统一宽收，运行时按
                // ScalarValue 变体分派）；interval 形态暂不收（语料无）
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl ScalarUDFImpl for IsFiniteUdf {
        fn name(&self) -> &str {
            "isfinite"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Boolean)
        }

        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.len() != 1 {
                return Err(DataFusionError::Execution(
                    "isfinite requires exactly 1 argument".into(),
                ));
            }
            let sv = to_scalar_value(&args.args.into_iter().next().unwrap())?;
            let out = match sv {
                ScalarValue::Null => ScalarValue::Boolean(None),
                // date 哨兵 = parse_pg_date_literal 的 ±infinity ISO 文本对应
                // 的 Date32 天数（9999-12-31=2932896 / 0001-01-01=-719162，
                // 1970-01-01 纪元）。改写层把 'infinity'::date 规范化为哨兵
                // 字面量后才到本 UDF——判据必须跟哨兵值走（i32::MAX/MIN 是
                // 写入侧 timestamp 哨兵口径，date 读侧域端点不同）。
                ScalarValue::Date32(d) => ScalarValue::Boolean(Some(
                    !matches!(d, Some(2_932_896) | Some(-719_162)),
                )),
                ScalarValue::Date64(d) => ScalarValue::Boolean(Some(
                    !matches!(d, Some(i64::MAX) | Some(i64::MIN)),
                )),
                ScalarValue::TimestampSecond(t, _)
                | ScalarValue::TimestampMillisecond(t, _)
                | ScalarValue::TimestampMicrosecond(t, _)
                | ScalarValue::TimestampNanosecond(t, _) => ScalarValue::Boolean(Some(
                    !matches!(t, Some(i64::MAX) | Some(i64::MIN)),
                )),
                other => {
                    return Err(DataFusionError::Execution(format!(
                        "isfinite requires date/timestamp argument, got {}",
                        other.data_type()
                    )))
                }
            };
            Ok(to_columnar_value(out))
        }
    }
}
