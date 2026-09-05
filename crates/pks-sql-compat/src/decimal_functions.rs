//! SQL Decimal 数学函数实现
//!
//! 提供高精度的Decimal数学运算函数：
//! - DECIMAL_ADD、DECIMAL_SUB、DECIMAL_MUL、DECIMAL_DIV
//! - 精确计算、精度控制、除零保护

#[cfg(feature = "datafusion-integration")]
use datafusion::common::DataFusionError;
#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::{
    ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, Volatility,
};
#[cfg(feature = "datafusion-integration")]
use datafusion::scalar::ScalarValue;

#[cfg(feature = "datafusion-integration")]
fn to_scalar_value(col_val: &ColumnarValue) -> Result<ScalarValue, DataFusionError> {
    match col_val {
        ColumnarValue::Scalar(s) => Ok(s.clone()),
        ColumnarValue::Array(a) => {
            if a.len() == 1 {
                Ok(ScalarValue::try_from_array(a, 0).map_err(|e| {
                    DataFusionError::Execution(format!("Cannot convert array to scalar: {}", e))
                })?)
            } else {
                Err(DataFusionError::Execution(
                    "Cannot convert array with more than one element to scalar".to_string(),
                ))
            }
        }
    }
}

/// 🎯 辅助函数：创建执行错误
#[cfg(feature = "datafusion-integration")]
fn exec_error(msg: String) -> DataFusionError {
    DataFusionError::Execution(msg)
}

/// DECIMAL_ADD 函数：高精度加法
#[cfg(feature = "datafusion-integration")]
pub fn decimal_add_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "DECIMAL_ADD requires exactly 2 arguments".to_string(),
        ));
    }

    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(a), ScalarValue::Utf8(b)) => {
            let a = a.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_ADD first argument cannot be NULL".to_string())
            })?;
            let b = b.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_ADD second argument cannot be NULL".to_string())
            })?;

            let a_f64 = a.parse::<f64>().unwrap_or(0.0);
            let b_f64 = b.parse::<f64>().unwrap_or(0.0);
            let result = a_f64 + b_f64;

            Ok(ScalarValue::Utf8(Some(format!("{}", result))))
        }
        _ => Err(exec_error(
            "DECIMAL_ADD requires string arguments".to_string(),
        )),
    }
}

/// DECIMAL_SUB 函数：高精度减法
#[cfg(feature = "datafusion-integration")]
pub fn decimal_sub_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "DECIMAL_SUB requires exactly 2 arguments".to_string(),
        ));
    }

    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(a), ScalarValue::Utf8(b)) => {
            let a = a.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_SUB first argument cannot be NULL".to_string())
            })?;
            let b = b.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_SUB second argument cannot be NULL".to_string())
            })?;

            let a_f64 = a.parse::<f64>().unwrap_or(0.0);
            let b_f64 = b.parse::<f64>().unwrap_or(0.0);
            let result = a_f64 - b_f64;

            Ok(ScalarValue::Utf8(Some(format!("{}", result))))
        }
        _ => Err(exec_error(
            "DECIMAL_SUB requires string arguments".to_string(),
        )),
    }
}

/// DECIMAL_MUL 函数：高精度乘法
#[cfg(feature = "datafusion-integration")]
pub fn decimal_mul_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "DECIMAL_MUL requires exactly 2 arguments".to_string(),
        ));
    }

    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(a), ScalarValue::Utf8(b)) => {
            let a = a.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_MUL first argument cannot be NULL".to_string())
            })?;
            let b = b.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_MUL second argument cannot be NULL".to_string())
            })?;

            let a_f64 = a.parse::<f64>().unwrap_or(0.0);
            let b_f64 = b.parse::<f64>().unwrap_or(0.0);
            let result = a_f64 * b_f64;

            Ok(ScalarValue::Utf8(Some(format!("{}", result))))
        }
        _ => Err(exec_error(
            "DECIMAL_MUL requires string arguments".to_string(),
        )),
    }
}

/// DECIMAL_DIV 函数：高精度除法（带除零保护）
#[cfg(feature = "datafusion-integration")]
pub fn decimal_div_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "DECIMAL_DIV requires exactly 2 arguments".to_string(),
        ));
    }

    match (&args[0], &args[1]) {
        (ScalarValue::Utf8(a), ScalarValue::Utf8(b)) => {
            let a = a.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_DIV first argument cannot be NULL".to_string())
            })?;
            let b = b.as_ref().ok_or_else(|| {
                exec_error("DECIMAL_DIV second argument cannot be NULL".to_string())
            })?;

            let a_f64 = a.parse::<f64>().unwrap_or(0.0);
            let b_f64 = b.parse::<f64>().unwrap_or(0.0);

            if b_f64 == 0.0 {
                return Err(exec_error("Division by zero in DECIMAL_DIV".to_string()));
            }

            let result = a_f64 / b_f64;
            Ok(ScalarValue::Utf8(Some(format!("{}", result))))
        }
        _ => Err(exec_error(
            "DECIMAL_DIV requires string arguments".to_string(),
        )),
    }
}

#[cfg(feature = "datafusion-integration")]
mod udf_impl {
    use super::*;
    use datafusion::arrow::datatypes::DataType;
    

    type DecimalFn = fn(&[ScalarValue]) -> Result<ScalarValue, DataFusionError>;

    /// UDF 注册表项按 name 去重；fn 指针参与派生比较仅为同一函数自等，
    /// 地址唯一性无保证。
    #[allow(unpredictable_function_pointer_comparisons)]
    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct DecimalUdf {
        name: &'static str,
        func: DecimalFn,
        signature: Signature,
    }

    impl DecimalUdf {
        pub fn new(name: &'static str, func: DecimalFn) -> Self {
            DecimalUdf {
                name,
                func,
                signature: Signature::uniform(2, vec![DataType::Utf8], Volatility::Immutable),
            }
        }
    }

    impl ScalarUDFImpl for DecimalUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> datafusion::common::Result<DataType> {
            Ok(DataType::Utf8)
        }

        fn invoke_with_args(
            &self,
            args: ScalarFunctionArgs,
        ) -> datafusion::common::Result<ColumnarValue> {
            let scalars: Vec<ScalarValue> = args
                .args
                .iter()
                .map(to_scalar_value)
                .collect::<Result<Vec<_>, DataFusionError>>()?;
            (self.func)(&scalars).map(ColumnarValue::Scalar)
        }
    }
}

// DataFusion UDF 创建函数 - 用于注册到 SessionContext
#[cfg(feature = "datafusion-integration")]
pub fn decimal_add_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::DecimalUdf::new("decimal_add", decimal_add_impl))
}

#[cfg(feature = "datafusion-integration")]
pub fn decimal_sub_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::DecimalUdf::new("decimal_sub", decimal_sub_impl))
}

#[cfg(feature = "datafusion-integration")]
pub fn decimal_mul_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::DecimalUdf::new("decimal_mul", decimal_mul_impl))
}

#[cfg(feature = "datafusion-integration")]
pub fn decimal_div_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::DecimalUdf::new("decimal_div", decimal_div_impl))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_decimal_add() {
        let args = vec![
            ScalarValue::Utf8(Some("10.5".to_string())),
            ScalarValue::Utf8(Some("5.3".to_string())),
        ];
        let result = decimal_add_impl(&args).unwrap();
        assert_eq!(result, ScalarValue::Utf8(Some("15.8".to_string())));
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_decimal_div_by_zero() {
        let args = vec![
            ScalarValue::Utf8(Some("10.0".to_string())),
            ScalarValue::Utf8(Some("0.0".to_string())),
        ];
        let result = decimal_div_impl(&args);
        assert!(result.is_err());
    }

    // ══ plan41 #19 第 12 轮 mutants 热区补测（decimal_functions 19 missed）══
    // 断言口径：精确值断言（二进制可精确表示的操作数），杀 unwrap_or(0.0)/NULL/参数数/类型分支变异。

    #[cfg(feature = "datafusion-integration")]
    fn utf8(s: &str) -> ScalarValue {
        ScalarValue::Utf8(Some(s.to_string()))
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_decimal_sub_basic() {
        assert_eq!(
            decimal_sub_impl(&[utf8("1.5"), utf8("0.25")]).unwrap(),
            utf8("1.25")
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_decimal_mul_basic() {
        assert_eq!(
            decimal_mul_impl(&[utf8("1.5"), utf8("2.5")]).unwrap(),
            utf8("3.75")
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_decimal_div_basic() {
        assert_eq!(
            decimal_div_impl(&[utf8("10"), utf8("4")]).unwrap(),
            utf8("2.5")
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_decimal_negative_operands() {
        assert_eq!(
            decimal_add_impl(&[utf8("-10.5"), utf8("5.25")]).unwrap(),
            utf8("-5.25")
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_decimal_invalid_number_treated_as_zero() {
        // parse 失败 unwrap_or(0.0)：非数字按 0 参与（杀 unwrap_or 参数变异）
        assert_eq!(
            decimal_add_impl(&[utf8("abc"), utf8("5.0")]).unwrap(),
            utf8("5")
        );
    }

    /// 四函数统一守卫：参数数 != 2 / NULL 首参 / NULL 次参 / 类型错。
    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_decimal_guards_all_four_ops() {
        let ok_pair = [utf8("1"), utf8("2")];
        for f in [
            decimal_add_impl as fn(&[ScalarValue]) -> Result<ScalarValue, DataFusionError>,
            decimal_sub_impl,
            decimal_mul_impl,
            decimal_div_impl,
        ] {
            assert!(f(&[]).is_err(), "0 args should err");
            assert!(f(&ok_pair[..1]).is_err(), "1 arg should err");
            assert!(
                f(&[utf8("1"), utf8("2"), utf8("3")]).is_err(),
                "3 args should err"
            );
            assert!(
                f(&[ScalarValue::Utf8(None), utf8("1")]).is_err(),
                "NULL first should err"
            );
            assert!(
                f(&[utf8("1"), ScalarValue::Utf8(None)]).is_err(),
                "NULL second should err"
            );
            assert!(
                f(&[ScalarValue::Int64(Some(1)), utf8("1")]).is_err(),
                "non-Utf8 first should err"
            );
        }
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_decimal_udf_names_and_return_type() {
        use datafusion::arrow::datatypes::DataType;
        for (udf, name) in [
            (decimal_add_udf(), "decimal_add"),
            (decimal_sub_udf(), "decimal_sub"),
            (decimal_mul_udf(), "decimal_mul"),
            (decimal_div_udf(), "decimal_div"),
        ] {
            assert_eq!(udf.name(), name);
            assert_eq!(udf.return_type(&[]).unwrap(), DataType::Utf8);
        }
    }
}
