//! if UDF（自 math_functions.rs 1:1 下沉）：入口 + impl + tests 原样聚合。

/// MySQL `if(cond, then, else)`：三元条件函数。
/// - cond 为真（非 0 且非 NULL）返回 then，否则返回 else
/// - NULL cond 视为 false，返回 else
#[cfg(feature = "datafusion-integration")]
pub fn if_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(if_udf_impl::IfUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod if_udf_impl {
    use datafusion::arrow::array::{
        BooleanArray, Float64Array, Int64Array, LargeStringArray, StringArray,
    };
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct IfUdf {
        signature: Signature,
    }

    impl IfUdf {
        pub fn new() -> Self {
            IfUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for IfUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    pub(super) fn if_return_type(arg_types: &[DataType]) -> Result<DataType> {
        if arg_types.len() != 3 {
            return Ok(DataType::Null);
        }
        let then_type = &arg_types[1];
        let else_type = &arg_types[2];
        if then_type == else_type {
            return Ok(then_type.clone());
        }
        if is_numeric(then_type) && is_numeric(else_type) {
            return Ok(DataType::Float64);
        }
        if then_type == &DataType::Utf8 || else_type == &DataType::Utf8 {
            return Ok(DataType::Utf8);
        }
        if then_type == &DataType::LargeUtf8 || else_type == &DataType::LargeUtf8 {
            return Ok(DataType::LargeUtf8);
        }
        if then_type == &DataType::Boolean || else_type == &DataType::Boolean {
            return Ok(DataType::Boolean);
        }
        Ok(then_type.clone())
    }

    pub(super) fn is_numeric(dt: &DataType) -> bool {
        matches!(
            dt,
            DataType::Int8
                | DataType::Int16
                | DataType::Int32
                | DataType::Int64
                | DataType::UInt8
                | DataType::UInt16
                | DataType::UInt32
                | DataType::UInt64
                | DataType::Float32
                | DataType::Float64
                | DataType::Decimal128(_, _)
                | DataType::Decimal256(_, _)
        )
    }

    pub(super) fn cond_to_bool(sv: &ScalarValue) -> Option<bool> {
        match sv {
            ScalarValue::Boolean(Some(b)) => Some(*b),
            ScalarValue::Int8(Some(n)) => Some(*n != 0),
            ScalarValue::Int16(Some(n)) => Some(*n != 0),
            ScalarValue::Int32(Some(n)) => Some(*n != 0),
            ScalarValue::Int64(Some(n)) => Some(*n != 0),
            ScalarValue::UInt8(Some(n)) => Some(*n != 0),
            ScalarValue::UInt16(Some(n)) => Some(*n != 0),
            ScalarValue::UInt32(Some(n)) => Some(*n != 0),
            ScalarValue::UInt64(Some(n)) => Some(*n != 0),
            ScalarValue::Float32(Some(n)) => Some(*n != 0.0),
            ScalarValue::Float64(Some(n)) => Some(*n != 0.0),
            _ if sv.is_null() => None,
            _ => None,
        }
    }

    impl ScalarUDFImpl for IfUdf {
        fn name(&self) -> &str {
            "if"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, arg_types: &[DataType]) -> Result<DataType> {
            if_return_type(arg_types)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.len() != 3 {
                return Err(DataFusionError::Execution(format!(
                    "if() requires exactly 3 arguments, got {}",
                    args.args.len()
                )));
            }

            // 边界修正（ctype_* 文件实锤）：不能用 max().unwrap_or(1) 兜底——
            // 当任一数组参数长度为 0 时，该值会被标量贡献的 1 抬成 1，随后对
            // 长度 0 的列做 [0] 索引越界 panic（if.rs:152）。正确做法：n 取
            // 数组的真实最大长度；无数组参数（全标量）才广播为 1；若仅存在
            // 空数组则结果为 0 行。
            let array_max = args
                .args
                .iter()
                .filter_map(|a| match a {
                    ColumnarValue::Array(arr) => Some(arr.len()),
                    ColumnarValue::Scalar(_) => None,
                })
                .max()
                .unwrap_or(0);
            let len = if array_max == 0 {
                if args.args.iter().any(|a| matches!(a, ColumnarValue::Array(_))) {
                    0
                } else {
                    1
                }
            } else {
                array_max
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

            let arg_types: Vec<DataType> = args
                .arg_fields
                .iter()
                .map(|f| f.data_type().clone())
                .collect();
            let ret_type = if_return_type(&arg_types)?;

            let mut outs: Vec<ScalarValue> = Vec::with_capacity(len);
            for i in 0..len {
                // 安全索引：正常情况下各列长度均为 len（标量已广播），get 必中；
                // 防御性 unwrap_or 仅兜底病理性长度错位，杜绝越界 panic。
                let null = ScalarValue::Null;
                let cond = rows[0].get(i).unwrap_or(&null);
                let then = rows[1].get(i).unwrap_or(&null);
                let else_ = rows[2].get(i).unwrap_or(&null);

                let cond_bool = cond_to_bool(cond);
                let result = match cond_bool {
                    None => else_.clone(),
                    Some(true) => then.clone(),
                    Some(false) => else_.clone(),
                };
                outs.push(result);
            }

            build_if_array(&outs, &ret_type)
        }
    }

    fn build_if_array(
        outs: &[ScalarValue],
        ret_type: &DataType,
    ) -> Result<ColumnarValue> {
        match ret_type {
            DataType::Int64 => {
                let values: Vec<Option<i64>> = outs.iter().map(|sv| match sv {
                    ScalarValue::Int64(v) => *v,
                    ScalarValue::Int32(v) => v.map(|x| x as i64),
                    ScalarValue::Int16(v) => v.map(|x| x as i64),
                    ScalarValue::Int8(v) => v.map(|x| x as i64),
                    ScalarValue::UInt64(v) => v.map(|x| x as i64),
                    ScalarValue::UInt32(v) => v.map(|x| x as i64),
                    ScalarValue::UInt16(v) => v.map(|x| x as i64),
                    ScalarValue::UInt8(v) => v.map(|x| x as i64),
                    ScalarValue::Float64(v) => v.map(|x| x as i64),
                    ScalarValue::Float32(v) => v.map(|x| x as i64),
                    ScalarValue::Null => None,
                    _ => None,
                }).collect();
                Ok(ColumnarValue::Array(Arc::new(Int64Array::from(values))))
            }
            DataType::Float64 => {
                let values: Vec<Option<f64>> = outs.iter().map(|sv| match sv {
                    ScalarValue::Float64(v) => *v,
                    ScalarValue::Float32(v) => v.map(|x| x as f64),
                    ScalarValue::Int64(v) => v.map(|x| x as f64),
                    ScalarValue::Int32(v) => v.map(|x| x as f64),
                    ScalarValue::Int16(v) => v.map(|x| x as f64),
                    ScalarValue::Int8(v) => v.map(|x| x as f64),
                    ScalarValue::UInt64(v) => v.map(|x| x as f64),
                    ScalarValue::UInt32(v) => v.map(|x| x as f64),
                    ScalarValue::UInt16(v) => v.map(|x| x as f64),
                    ScalarValue::UInt8(v) => v.map(|x| x as f64),
                    ScalarValue::Null => None,
                    _ => None,
                }).collect();
                Ok(ColumnarValue::Array(Arc::new(Float64Array::from(values))))
            }
            DataType::Utf8 => {
                let values: Vec<Option<String>> = outs.iter().map(|sv| match sv {
                    ScalarValue::Utf8(v) => v.clone(),
                    ScalarValue::LargeUtf8(v) => v.clone(),
                    ScalarValue::Null => None,
                    _ => Some(format!("{}", sv)),
                }).collect();
                Ok(ColumnarValue::Array(Arc::new(StringArray::from(values))))
            }
            DataType::LargeUtf8 => {
                let values: Vec<Option<String>> = outs.iter().map(|sv| match sv {
                    ScalarValue::Utf8(v) => v.clone(),
                    ScalarValue::LargeUtf8(v) => v.clone(),
                    ScalarValue::Null => None,
                    _ => Some(format!("{}", sv)),
                }).collect();
                Ok(ColumnarValue::Array(Arc::new(LargeStringArray::from(values))))
            }
            DataType::Boolean => {
                let values: Vec<Option<bool>> = outs.iter().map(|sv| match sv {
                    ScalarValue::Boolean(v) => *v,
                    ScalarValue::Null => None,
                    _ => None,
                }).collect();
                Ok(ColumnarValue::Array(Arc::new(BooleanArray::from(values))))
            }
            _ => {
                let values: Vec<Option<String>> = outs
                    .iter()
                    .map(|sv| Some(format!("{}", sv)))
                    .collect();
                Ok(ColumnarValue::Array(Arc::new(StringArray::from(values))))
            }
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod if_udf_tests {
    use super::if_udf_impl::{cond_to_bool, if_return_type};
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::ScalarValue;

    #[test]
    fn if_cond_to_bool() {
        assert_eq!(cond_to_bool(&ScalarValue::Boolean(Some(true))), Some(true));
        assert_eq!(cond_to_bool(&ScalarValue::Boolean(Some(false))), Some(false));
        assert_eq!(cond_to_bool(&ScalarValue::Int64(Some(0))), Some(false));
        assert_eq!(cond_to_bool(&ScalarValue::Int64(Some(1))), Some(true));
        assert_eq!(cond_to_bool(&ScalarValue::Int64(Some(-5))), Some(true));
        assert_eq!(cond_to_bool(&ScalarValue::Float64(Some(0.0))), Some(false));
        assert_eq!(cond_to_bool(&ScalarValue::Float64(Some(3.14))), Some(true));
        assert_eq!(cond_to_bool(&ScalarValue::Null), None);
    }

    #[test]
    fn if_return_type_matches() {
        let t = vec![DataType::Int64, DataType::Int64, DataType::Int64];
        assert_eq!(if_return_type(&t).unwrap(), DataType::Int64);

        let t = vec![DataType::Boolean, DataType::Utf8, DataType::Utf8];
        assert_eq!(if_return_type(&t).unwrap(), DataType::Utf8);

        let t = vec![DataType::Boolean, DataType::Int64, DataType::Float64];
        assert_eq!(if_return_type(&t).unwrap(), DataType::Float64);
    }

    /// 回归钉（ctype_* 文件）：空数组（0 行 batch）入参必须产出**长度 0**
    /// 的结果数组，不得因 max().unwrap_or(1) 兜底而对长度 0 列做 [0] 索引
    /// 越界 panic（if.rs:152）。
    #[test]
    fn if_empty_array_no_panic() {
        use super::if_udf_impl::IfUdf;
        use datafusion::arrow::array::{Array, ArrayRef, BooleanArray, Int64Array};
        use datafusion::arrow::datatypes::{DataType, Field};
        use datafusion::common::ScalarValue;
        use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl};
        use std::sync::Arc;
        let udf = IfUdf::new();
        let empty_bool: ArrayRef = Arc::new(BooleanArray::from(Vec::<Option<bool>>::new()));
        let empty_i64: ArrayRef = Arc::new(Int64Array::from(Vec::<Option<i64>>::new()));
        let out = udf
            .invoke_with_args(ScalarFunctionArgs {
                args: vec![
                    ColumnarValue::Array(empty_bool),
                    ColumnarValue::Array(empty_i64.clone()),
                    ColumnarValue::Array(empty_i64),
                ],
                arg_fields: vec![
                    Arc::new(Field::new("c", DataType::Boolean, true)),
                    Arc::new(Field::new("t", DataType::Int64, true)),
                    Arc::new(Field::new("e", DataType::Int64, true)),
                ],
                number_rows: 0,
                return_field: Arc::new(Field::new("o", DataType::Int64, true)),
                config_options: Arc::new(datafusion::config::ConfigOptions::default()),
            })
            .expect("invoke on empty arrays");
        match out {
            ColumnarValue::Array(a) => assert_eq!(a.len(), 0, "空数组入参必须产长度 0 数组"),
            ColumnarValue::Scalar(_) => panic!("空数组入参不得产出标量"),
        }
        // 全标量（无数组参数）应产长度 1 的输出且不 panic（既有设计：
        // build_if_array 恒产 Array，由 DF 广播，标量入参不再特判为 Scalar）。
        let sc = udf
            .invoke_with_args(ScalarFunctionArgs {
                args: vec![
                    ColumnarValue::Scalar(ScalarValue::Boolean(Some(true))),
                    ColumnarValue::Scalar(ScalarValue::Int64(Some(1))),
                    ColumnarValue::Scalar(ScalarValue::Int64(Some(0))),
                ],
                arg_fields: vec![
                    Arc::new(Field::new("c", DataType::Boolean, true)),
                    Arc::new(Field::new("t", DataType::Int64, true)),
                    Arc::new(Field::new("e", DataType::Int64, true)),
                ],
                number_rows: 1,
                return_field: Arc::new(Field::new("o", DataType::Int64, true)),
                config_options: Arc::new(datafusion::config::ConfigOptions::default()),
            })
            .expect("invoke on all scalars");
        match sc {
            ColumnarValue::Array(a) => assert_eq!(a.len(), 1, "全标量产长度 1 数组"),
            ColumnarValue::Scalar(_) => {} // 若未来改为标量产标量亦接受
        }
    }
}
