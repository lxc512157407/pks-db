//! truncate UDF（自 math_functions.rs 1:1 下沉）：入口 + impl + tests 原样聚合。

/// MySQL `truncate(x, d)`：截断到 d 位小数（不四舍五入）。
/// - d > 0：保留 d 位小数
/// - d = 0：取整
/// - d < 0：截断到小数点左（十/百/千位）
/// 边界：d > 308 时 10^d = inf，透传原值（同 round UDF 的 inf 语义）。
#[cfg(feature = "datafusion-integration")]
pub fn truncate_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(truncate_udf_impl::TruncateUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod truncate_udf_impl {
    use datafusion::arrow::array::Float64Array;
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct TruncateUdf {
        signature: Signature,
    }

    impl TruncateUdf {
        pub fn new() -> Self {
            TruncateUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for TruncateUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    pub(super) fn truncate_of_scalar(x: f64, d: i64) -> f64 {
        if d > 308 {
            return x;
        }
        if d < -308 {
            return 0.0;
        }
        let factor = 10f64.powi(d as i32);
        (x * factor).trunc() / factor
    }

    impl ScalarUDFImpl for TruncateUdf {
        fn name(&self) -> &str {
            "truncate"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Float64)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.len() != 2 {
                return Err(DataFusionError::Execution(format!(
                    "truncate() requires exactly 2 arguments, got {}",
                    args.args.len()
                )));
            }

            let len = {
                // 行数口径（if.rs 2026-10-07 先例，locate.rs insert.slt panic 同族
                // 批量加固 2026-10-10）：数组侧真实最大长度；有数组参数但全为
                // 空数组 → 0 行；全标量 → 广播 1 行。取 max 会把「标量×空数组」
                // 混参撑成 1 行 → 数组侧 rows 越界 panic。
                let array_max = args
                    .args
                    .iter()
                    .filter_map(|a| match a {
                        ColumnarValue::Array(arr) => Some(arr.len()),
                        ColumnarValue::Scalar(_) => None,
                    })
                    .max()
                    .unwrap_or(0);
                if array_max == 0 {
                    if args.args.iter().any(|a| matches!(a, ColumnarValue::Array(_))) {
                        0
                    } else {
                        1
                    }
                } else {
                    array_max
                }
            };

            let rows: Vec<Vec<ScalarValue>> = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => Ok((0..len).map(|_| s.clone()).collect::<Vec<_>>()),
                    ColumnarValue::Array(arr) => {
                        (0..arr.len())
                            .map(|i| ScalarValue::try_from_array(arr, i))
                            .collect::<Result<Vec<_>, _>>()
                    }
                })
                .collect::<Result<Vec<Vec<ScalarValue>>, _>>()?;

            let mut outs: Vec<Option<f64>> = Vec::with_capacity(len);
            for i in 0..len {
                let x = &rows[0][i];
                let d = &rows[1][i];

                let val: Option<f64> = match (x, d) {
                    (ScalarValue::Float64(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(*x, *d))
                    }
                    (ScalarValue::Float32(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(f64::from(*x), *d))
                    }
                    (ScalarValue::Int64(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(*x as f64, *d))
                    }
                    (ScalarValue::Int32(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(i64::from(*x) as f64, *d))
                    }
                    (ScalarValue::Int16(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(i64::from(*x) as f64, *d))
                    }
                    (ScalarValue::Int8(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(i64::from(*x) as f64, *d))
                    }
                    (ScalarValue::UInt64(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(*x as f64, *d))
                    }
                    (ScalarValue::UInt32(Some(x)), ScalarValue::Int64(Some(d))) => {
                        Some(truncate_of_scalar(u64::from(*x) as f64, *d))
                    }
                    (ScalarValue::Float64(Some(x)), ScalarValue::Int32(Some(d))) => {
                        Some(truncate_of_scalar(*x, i64::from(*d)))
                    }
                    // DECIMAL 入参（DIV 改写 DECIMAL 化批）：MySQL TRUNCATE
                    // 本就接受 DECIMAL（`TRUNCATE(2.5000,0)`=2）——i128 值带
                    // scale 先还原 f64 求值（语料为字面量级数值，f64 承载面够）
                    (
                        ScalarValue::Decimal128(Some(x), _, scale),
                        ScalarValue::Int64(Some(d)),
                    ) => Some(truncate_of_scalar(
                        *x as f64 / 10f64.powi(*scale as i32),
                        *d,
                    )),
                    (
                        ScalarValue::Decimal128(Some(x), _, scale),
                        ScalarValue::Int32(Some(d)),
                    ) => Some(truncate_of_scalar(
                        *x as f64 / 10f64.powi(*scale as i32),
                        i64::from(*d),
                    )),
                    _ if x.is_null() || d.is_null() => {
                        outs.push(None);
                        continue;
                    }
                    _ => {
                        return Err(DataFusionError::Execution(format!(
                            "truncate() unsupported arg types: {:?}",
                            [x.data_type(), d.data_type()]
                        )));
                    }
                };
                outs.push(val);
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                Float64Array::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod truncate_udf_tests {
    use super::truncate_udf_impl::truncate_of_scalar;

    #[test]
    fn truncate_basic_cases() {
        assert_eq!(truncate_of_scalar(123.456, 0), 123.0);
        assert_eq!(truncate_of_scalar(123.456, 1), 123.4);
        assert_eq!(truncate_of_scalar(123.456, 2), 123.45);
        assert_eq!(truncate_of_scalar(123.456, -1), 120.0);
        assert_eq!(truncate_of_scalar(123.456, -2), 100.0);
        assert_eq!(truncate_of_scalar(-123.456, 0), -123.0);
        assert_eq!(truncate_of_scalar(-123.456, 1), -123.4);
    }

    #[test]
    fn truncate_overflow_guards() {
        assert_eq!(truncate_of_scalar(123.456, 309), 123.456);
        assert_eq!(truncate_of_scalar(123.456, -309), 0.0);
    }
}
