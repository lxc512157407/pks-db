//! bin UDF（自 math_functions.rs 1:1 下沉）：入口 + impl + tests 原样聚合。

/// MySQL `bin(n)`：整数的二进制字符串（无 0b 前缀；负数按 u64 补码）。
/// DF 内置无此函数。
#[cfg(feature = "datafusion-integration")]
pub fn bin_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(bin_udf_impl::BinUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod bin_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct BinUdf {
        signature: Signature,
    }

    impl BinUdf {
        pub fn new() -> Self {
            BinUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for BinUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    pub(super) fn int_of_scalar(v: &ScalarValue) -> Result<u64> {
        if v.is_null() {
            return Err(DataFusionError::Execution("bin(NULL) is NULL".to_string()));
        }
        match v {
            ScalarValue::Int8(Some(x)) => Ok(*x as i64 as u64),
            ScalarValue::Int16(Some(x)) => Ok(*x as i64 as u64),
            ScalarValue::Int32(Some(x)) => Ok(*x as i64 as u64),
            ScalarValue::Int64(Some(x)) => Ok(*x as u64),
            ScalarValue::UInt8(Some(x)) => Ok(*x as u64),
            ScalarValue::UInt16(Some(x)) => Ok(*x as u64),
            ScalarValue::UInt32(Some(x)) => Ok(*x as u64),
            ScalarValue::UInt64(Some(x)) => Ok(*x),
            other => Err(DataFusionError::Execution(format!(
                "bin() unsupported arg type: {:?}",
                other.data_type()
            ))),
        }
    }

    impl ScalarUDFImpl for BinUdf {
        fn name(&self) -> &str {
            "bin"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            // BATCH-49 修复：原实现仅支持标量且把多值 concat 进单串——
            // `select bin(col) from 多行表` 直接 "supports scalar args only"
            //（bug15583 语句实锤）。MySQL bin() 逐行输出二进制字符串。
            let first = args.args.first().cloned().unwrap_or(ColumnarValue::Scalar(
                ScalarValue::Int64(None),
            ));
            // 边界修正（csv.slt 实锤）：n 取输入数组真实长度，不能用
            // number_rows.max(1) 兜底——空数组（0 行 batch）时 number_rows=0，
            // 强成 1 后对长度 0 数组 try_from_array(0) 触发 BinaryArray::value(0)
            // 越界 panic（arrow byte_array.rs:343）。
            let n = match &first {
                ColumnarValue::Scalar(_) => 1,
                ColumnarValue::Array(arr) => arr.len(),
            };
            let values: Vec<Option<String>> = (0..n)
                .map(|i| {
                    let sv = match &first {
                        ColumnarValue::Scalar(s) => s.clone(),
                        ColumnarValue::Array(arr) => ScalarValue::try_from_array(arr, i)
                            .unwrap_or(ScalarValue::Null),
                    };
                    int_of_scalar(&sv).ok().map(|v| format!("{v:b}"))
                })
                .collect();
            if matches!(first, ColumnarValue::Scalar(_)) {
                Ok(ColumnarValue::Scalar(ScalarValue::Utf8(
                    values.into_iter().next().flatten(),
                )))
            } else {
                Ok(ColumnarValue::Array(std::sync::Arc::new(
                    datafusion::arrow::array::StringArray::from(values),
                )))
            }
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod bin_udf_tests {
    use super::bin_udf_impl::int_of_scalar;
    use datafusion::common::ScalarValue;

    #[test]
    fn bin_int_forms() {
        assert_eq!(int_of_scalar(&ScalarValue::Int64(Some(5))).unwrap(), 5);
        assert_eq!(int_of_scalar(&ScalarValue::Int32(Some(255))).unwrap(), 255);
    }

    /// BATCH-49 回归钉：数组路径逐行输出（原实现 "supports scalar args
    /// only" 直接报错——bug15583 `select bin(b) from 多行表` 实锤）。
    #[test]
    fn bin_array_per_row() {
        use super::bin_udf_impl::BinUdf;
        use datafusion::arrow::array::{Array, ArrayRef, Int64Array};
        use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl};
        use std::sync::Arc;
        let udf = BinUdf::new();
        let arr: ArrayRef = Arc::new(Int64Array::from(vec![Some(5), None, Some(255)]));
        let out = udf
            .invoke_with_args(ScalarFunctionArgs {
                args: vec![ColumnarValue::Array(arr)],
                arg_fields: vec![],
                number_rows: 3,
                return_field: Arc::new(
                    datafusion::arrow::datatypes::Field::new(
                        "o",
                        datafusion::arrow::datatypes::DataType::Utf8,
                        true,
                    ),
                ),
                config_options: Arc::new(datafusion::config::ConfigOptions::default()),
            })
            .expect("invoke");
        match out {
            ColumnarValue::Array(a) => {
                let sa = a
                    .as_any()
                    .downcast_ref::<datafusion::arrow::array::StringArray>()
                    .expect("string array");
                assert_eq!(sa.value(0), "101", "bin(5)=101");
                assert!(sa.is_null(1), "NULL 行传播");
                assert_eq!(sa.value(2), "11111111", "bin(255)");
            }
            other => panic!("array 入参必须产 array: {other:?}"),
        }
    }

    /// 回归钉（csv.slt）：空数组（0 行 batch）入参必须产出**长度 0** 的数组，
    /// 不得因 number_rows.max(1) 兜底而对长度 0 数组 try_from_array(0) 越界
    /// panic（arrow byte_array.rs:343 BinaryArray::value(0)）。
    #[test]
    fn bin_empty_array_no_panic() {
        use super::bin_udf_impl::BinUdf;
        use datafusion::arrow::array::{Array, ArrayRef, Int64Array};
        use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl};
        use std::sync::Arc;
        let udf = BinUdf::new();
        let arr: ArrayRef = Arc::new(Int64Array::from(Vec::<Option<i64>>::new()));
        let out = udf
            .invoke_with_args(ScalarFunctionArgs {
                args: vec![ColumnarValue::Array(arr)],
                arg_fields: vec![],
                number_rows: 0,
                return_field: Arc::new(datafusion::arrow::datatypes::Field::new(
                    "o",
                    datafusion::arrow::datatypes::DataType::Utf8,
                    true,
                )),
                config_options: Arc::new(datafusion::config::ConfigOptions::default()),
            })
            .expect("invoke on empty array");
        match out {
            ColumnarValue::Array(a) => assert_eq!(a.len(), 0, "空数组入参必须产长度 0 数组"),
            ColumnarValue::Scalar(_) => panic!("空数组入参不得产出标量"),
        }
    }
}
