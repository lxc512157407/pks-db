//! mod_op UDF（自 math_functions.rs 1:1 下沉）。

/// MySQL `mod(a, b)`：整数取余（等价于 `a % b`）。
/// DF 有 `%` 运算符但无 `mod()` 函数形式。
#[cfg(feature = "datafusion-integration")]
pub fn mod_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(mod_udf_impl::ModUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod mod_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct ModUdf {
        signature: Signature,
    }

    impl ModUdf {
        pub fn new() -> Self {
            ModUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for ModUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    pub(super) fn mod_of_scalar(a: i64, b: i64) -> i64 {
        a % b
    }

    impl ScalarUDFImpl for ModUdf {
        fn name(&self) -> &str {
            "mod"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Int64)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.len() != 2 {
                return Err(DataFusionError::Execution(format!(
                    "mod() requires exactly 2 arguments, got {}",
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

            let mut outs: Vec<Option<i64>> = Vec::with_capacity(len);
            for i in 0..len {
                let a = &rows[0][i];
                let b = &rows[1][i];

                let val: Option<i64> = match (a, b) {
                    (ScalarValue::Int64(Some(a)), ScalarValue::Int64(Some(b))) => {
                        if b == &0 { None } else { Some(mod_of_scalar(*a, *b)) }
                    }
                    (ScalarValue::Int32(Some(a)), ScalarValue::Int32(Some(b))) => {
                        if b == &0 { None } else { Some((a % b) as i64) }
                    }
                    (ScalarValue::Int16(Some(a)), ScalarValue::Int16(Some(b))) => {
                        if b == &0 { None } else { Some((a % b) as i64) }
                    }
                    (ScalarValue::Int8(Some(a)), ScalarValue::Int8(Some(b))) => {
                        if b == &0 { None } else { Some((a % b) as i64) }
                    }
                    (ScalarValue::UInt64(Some(a)), ScalarValue::UInt64(Some(b))) => {
                        if b == &0 { None } else { Some((a % b) as i64) }
                    }
                    (ScalarValue::UInt32(Some(a)), ScalarValue::UInt32(Some(b))) => {
                        if b == &0 { None } else { Some((a % b) as i64) }
                    }
                    _ if a.is_null() || b.is_null() => {
                        outs.push(None);
                        continue;
                    }
                    _ => {
                        return Err(DataFusionError::Execution(format!(
                            "mod() unsupported arg types: {:?}",
                            [a.data_type(), b.data_type()]
                        )));
                    }
                };
                outs.push(val);
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::Int64Array::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod mod_udf_tests {
    use super::mod_udf_impl::mod_of_scalar;

    #[test]
    fn mod_basic_cases() {
        assert_eq!(mod_of_scalar(8, 5), 3);
        assert_eq!(mod_of_scalar(8, 1), 0);
        assert_eq!(mod_of_scalar(-8, 5), -3);
        assert_eq!(mod_of_scalar(10, 3), 1);
    }
}
