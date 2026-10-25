//! boolean_functions UDF（plan70 ①：boolean.slt 直接调用 PG 内置
//! `booleq(bool,bool)` / `boolne(bool,bool)`——它们本是 PG `=` / `<>` 运算符
//! 在 boolean 类型上的底层支撑函数，但语料以 SQL 函数形式直接调用
//! （`WHERE booleq(bool 'false', f1)` / `WHERE boolne(a,b)`）。PKS 此前未注册
//! → Invalid function。补两个薄 UDF，语义对齐 PG：任一参数为 NULL 时结果
//! 为 NULL（三值逻辑传播），否则 `booleq`=相等 / `boolne`=不等。

#[cfg(feature = "datafusion-integration")]
pub fn booleq_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(bool_cmp_impl::BoolCmpUdf::new_eq())
}

#[cfg(feature = "datafusion-integration")]
pub fn boolne_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(bool_cmp_impl::BoolCmpUdf::new_ne())
}

#[cfg(feature = "datafusion-integration")]
mod bool_cmp_impl {
    use datafusion::arrow::array::BooleanArray;
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct BoolCmpUdf {
        signature: Signature,
        name: &'static str,
        is_eq: bool,
    }

    impl BoolCmpUdf {
        pub fn new_eq() -> Self {
            BoolCmpUdf {
                signature: Signature::exact(
                    vec![DataType::Boolean, DataType::Boolean],
                    Volatility::Immutable,
                ),
                name: "booleq",
                is_eq: true,
            }
        }
        pub fn new_ne() -> Self {
            BoolCmpUdf {
                signature: Signature::exact(
                    vec![DataType::Boolean, DataType::Boolean],
                    Volatility::Immutable,
                ),
                name: "boolne",
                is_eq: false,
            }
        }
    }

    impl ScalarUDFImpl for BoolCmpUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Boolean)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.len() != 2 {
                return Err(DataFusionError::Execution(format!(
                    "{}() requires exactly 2 arguments, got {}",
                    self.name,
                    args.args.len()
                )));
            }

            // 行数口径（mod_op.rs 先例）：取数组侧真实最大长度；有数组参数
            // 但全为空数组 → 0 行；全标量 → 广播 1 行。
            let len = {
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
                    ColumnarValue::Array(arr) => (0..arr.len())
                        .map(|i| ScalarValue::try_from_array(arr, i))
                        .collect::<Result<Vec<_>, _>>(),
                })
                .collect::<Result<Vec<Vec<ScalarValue>>, _>>()?;

            let mut outs: Vec<Option<bool>> = Vec::with_capacity(len);
            for i in 0..len {
                let a = &rows[0][i];
                let b = &rows[1][i];
                let val: Option<bool> = match (a, b) {
                    (ScalarValue::Boolean(x), ScalarValue::Boolean(y)) => match (x, y) {
                        (Some(x), Some(y)) => Some(if self.is_eq { x == y } else { x != y }),
                        // 任一为 NULL → 结果 NULL（三值逻辑传播，对齐 PG）
                        _ => None,
                    },
                    _ => {
                        return Err(DataFusionError::Execution(format!(
                            "{}() requires boolean arguments, got {:?}",
                            self.name,
                            [a.data_type(), b.data_type()]
                        )))
                    }
                };
                outs.push(val);
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(BooleanArray::from(outs))))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod bool_cmp_tests {
    use super::{booleq_udf, boolne_udf};
    use datafusion::arrow::array::{Array, BooleanArray};
    use datafusion::arrow::datatypes::{DataType, Field};
    use datafusion::common::ScalarValue;
    use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs};
    use std::sync::Arc;

    fn invoke(
        udf: &datafusion::logical_expr::ScalarUDF,
        a: ColumnarValue,
        b: ColumnarValue,
    ) -> Vec<Option<bool>> {
        let arg_fields: Vec<Arc<Field>> = vec![
            Arc::new(Field::new("a", DataType::Boolean, true)),
            Arc::new(Field::new("b", DataType::Boolean, true)),
        ];
        let args = ScalarFunctionArgs {
            args: vec![a, b],
            arg_fields,
            number_rows: 1,
            return_field: Arc::new(Field::new("x", DataType::Boolean, true)),
            config_options: Arc::new(datafusion::config::ConfigOptions::default()),
        };
        match udf.invoke_with_args(args).unwrap() {
            ColumnarValue::Array(arr) => {
                let ba = arr.as_any().downcast_ref::<BooleanArray>().unwrap();
                (0..ba.len()).map(|i| ba.is_null(i).then_some(None).unwrap_or(Some(ba.value(i)))).collect()
            }
            ColumnarValue::Scalar(s) => vec![match s {
                ScalarValue::Boolean(x) => x,
                _ => panic!("expected boolean scalar"),
            }],
        }
    }

    #[test]
    fn booleq_basic() {
        let u = booleq_udf();
        assert_eq!(
            invoke(&u, ColumnarValue::Scalar(ScalarValue::Boolean(Some(true))), ColumnarValue::Scalar(ScalarValue::Boolean(Some(true)))),
            vec![Some(true)]
        );
        assert_eq!(
            invoke(&u, ColumnarValue::Scalar(ScalarValue::Boolean(Some(true))), ColumnarValue::Scalar(ScalarValue::Boolean(Some(false)))),
            vec![Some(false)]
        );
    }

    #[test]
    fn boolne_basic() {
        let u = boolne_udf();
        assert_eq!(
            invoke(&u, ColumnarValue::Scalar(ScalarValue::Boolean(Some(true))), ColumnarValue::Scalar(ScalarValue::Boolean(Some(false)))),
            vec![Some(true)]
        );
        assert_eq!(
            invoke(&u, ColumnarValue::Scalar(ScalarValue::Boolean(Some(true))), ColumnarValue::Scalar(ScalarValue::Boolean(Some(true)))),
            vec![Some(false)]
        );
    }

    #[test]
    fn null_propagation() {
        let u = booleq_udf();
        assert_eq!(
            invoke(&u, ColumnarValue::Scalar(ScalarValue::Boolean(Some(true))), ColumnarValue::Scalar(ScalarValue::Boolean(None))),
            vec![None]
        );
        let u2 = boolne_udf();
        assert_eq!(
            invoke(&u2, ColumnarValue::Scalar(ScalarValue::Boolean(None)), ColumnarValue::Scalar(ScalarValue::Boolean(None))),
            vec![None]
        );
    }

    // 标量×数组广播：WHERE booleq(bool 'false', f1) 形态
    #[test]
    fn scalar_array_broadcast() {
        let u = booleq_udf();
        let col = ColumnarValue::Array(Arc::new(BooleanArray::from(vec![
            Some(false),
            Some(true),
            Some(false),
        ])));
        let lit = ColumnarValue::Scalar(ScalarValue::Boolean(Some(false)));
        let got = invoke(&u, lit, col);
        assert_eq!(got, vec![Some(true), Some(false), Some(true)]);
    }
}
