//! 数学函数 UDF——修复 DataFusion 内置函数的上游缺陷。
//!
//! # round 覆盖（2026-09-08，DuckDB 语料 function/numeric/test_round.test 实锤）
//!
//! DF 54 `round_float` 用 `10f64.powi(decimal_places)` 计算舍入因子：
//! `round(42.12345, 1000)` → factor=inf → `x*inf=inf` → `inf.round()/inf=NaN`
//! （期望=原值 42.12345——scale 超出浮点有效精度时舍位是无操作，
//! DuckDB/PG 同语义）。修复：|decimal_places| > 308 时因子溢出，
//! 浮点输入直接透传原值；其余路径委托 DF 内置 round（decimal/整型
//! 路径不受此缺陷影响）。

#[cfg(feature = "datafusion-integration")]
pub fn round_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(round_udf_impl::RoundUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod round_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::functions::math::round;
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    /// 10f64 的最大不溢出幂：10^308 ≈ 1.8e308 < f64::MAX，10^309 = inf
    const MAX_SAFE_POW10: i64 = 308;

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct RoundUdf {
        signature: Signature,
        /// DF 内置 round（安全域委托执行）
        builtin: Arc<datafusion::logical_expr::ScalarUDF>,
    }

    impl RoundUdf {
        pub fn new() -> Self {
            RoundUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
                builtin: round(),
            }
        }
    }

    impl Default for RoundUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    impl ScalarUDFImpl for RoundUdf {
        fn name(&self) -> &str {
            "round"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, arg_types: &[DataType]) -> Result<DataType> {
            self.builtin.return_type(arg_types)
        }
        fn return_field_from_args(
            &self,
            args: datafusion::logical_expr::ReturnFieldArgs,
        ) -> Result<datafusion::arrow::datatypes::FieldRef> {
            self.builtin.return_field_from_args(args)
        }

        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if let [value, decimals] = args.args.as_slice() {
                let places: Option<i64> = match decimals {
                    ColumnarValue::Scalar(ScalarValue::Int64(Some(d))) => Some(*d),
                    ColumnarValue::Scalar(ScalarValue::Int32(Some(d))) => Some(i64::from(*d)),
                    _ => None,
                };
                let float_input = matches!(
                    value.data_type(),
                    DataType::Float32 | DataType::Float64
                );
                // 因子溢出域且浮点输入：10^|places| 为 inf/0，内置会产出
                // NaN（x*inf=inf → inf/inf=NaN）。舍位到超出 f64 精度边界
                // = 无操作（PG/DuckDB 语义），直接透传原值。
                if let Some(d) = places {
                    if float_input && d.unsigned_abs() > MAX_SAFE_POW10 as u64 {
                        if d > MAX_SAFE_POW10 {
                            // 正向溢出：舍位超出 f64 精度边界=无操作，透传原值
                            //（PG/DuckDB 语义）
                            return Ok(value.clone());
                        }
                        // 负向溢出：因子 10^-n 次幂为 0，x*0 取整恒 0（|x|<10^308）
                        let zero = match value {
                            ColumnarValue::Scalar(s) => {
                                ScalarValue::new_zero(&s.data_type())?
                            }
                            ColumnarValue::Array(a) => {
                                ScalarValue::new_zero(&a.data_type().clone())?
                            }
                        };
                        return Ok(ColumnarValue::Scalar(zero));
                    }
                    if let ColumnarValue::Scalar(ScalarValue::Int64(_)) = decimals {
                        // DF54 缺陷二：coerce 签名统一产出 Int64，执行层
                        // decimal_places_from_scalar 却不认 Int64 字面量外的
                        // 形态（i32 域内 cast 后委托）
                        let d32 = i32::try_from(d).map_err(|_| {
                            DataFusionError::Execution(format!(
                                "round decimal_places {d} is out of supported i32 range"
                            ))
                        })?;
                        let mut fixed = args.args.clone();
                        fixed[1] = ColumnarValue::Scalar(ScalarValue::Int32(Some(d32)));
                        let fixed_args = ScalarFunctionArgs {
                            args: fixed,
                            arg_fields: args.arg_fields.clone(),
                            number_rows: args.number_rows,
                            return_field: Arc::clone(&args.return_field),
                            config_options: Arc::clone(&args.config_options),
                        };
                        return self.builtin.invoke_with_args(fixed_args);
                    }
                }
            }
            // 安全域（含单参 round(x)）：委托 DF 内置实现
            self.builtin.invoke_with_args(args)
        }
    }
}
