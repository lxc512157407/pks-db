//! repeat UDF（自 math_functions.rs 1:1 下沉）：入口 + impl + tests 原样聚合。

#[cfg(all(test, feature = "datafusion-integration"))]
mod repeat_udf_tests {
    use super::repeat_udf_impl::RepeatUdf;
    use datafusion::common::ScalarValue;
    use datafusion::logical_expr::{ScalarFunctionArgs, ScalarUDFImpl};

    fn invoke(args: Vec<ScalarValue>) -> String {
        let udf = RepeatUdf::new();
        let cvs: Vec<_> = args
            .into_iter()
            .map(datafusion::logical_expr::ColumnarValue::Scalar)
            .collect();
        let out = udf
            .invoke_with_args(ScalarFunctionArgs {
                args: cvs,
                arg_fields: vec![],
                number_rows: 1,
                return_field: std::sync::Arc::new(
                    datafusion::arrow::datatypes::Field::new(
                        "o",
                        datafusion::arrow::datatypes::DataType::Utf8,
                        true,
                    ),
                ),
                config_options: std::sync::Arc::new(
                    datafusion::config::ConfigOptions::default(),
                ),
            })
            .unwrap();
        match out {
            datafusion::logical_expr::ColumnarValue::Array(arr) => {
                let s = arr.as_any().downcast_ref::<datafusion::arrow::array::StringArray>()
                    .unwrap();
                s.value(0).to_string()
            }
            _ => panic!("expected array"),
        }
    }

    #[test]
    fn repeat_int_args_mysql_coercion() {
        // REPEAT(1,2) → "11"（MySQL 数字隐式转字符串；DF 内置拒 Int64）
        assert_eq!(invoke(vec![ScalarValue::Int64(Some(1)), ScalarValue::Int64(Some(2))]), "11");
    }

    #[test]
    fn repeat_string_basic() {
        assert_eq!(
            invoke(vec![
                ScalarValue::Utf8(Some("ab".into())),
                ScalarValue::Int64(Some(3))
            ]),
            "ababab"
        );
    }

    #[test]
    fn repeat_zero_times_yields_empty() {
        assert_eq!(
            invoke(vec![
                ScalarValue::Utf8(Some("x".into())),
                ScalarValue::Int64(Some(0))
            ]),
            ""
        );
    }

    /// BATCH-49 崩溃回归钉：REPEAT(0125, 200000000) 的无界分配曾直接
    /// abort 进程（1.2e17 字节分配失败，tidb issues.slt 实锤）——现在
    /// 按 MySQL max_allowed_packet 语义报错（SLT expected=Error 对齐）。
    #[test]
    fn repeat_huge_count_errors_not_allocates() {
        let udf = RepeatUdf::new();
        let cvs: Vec<_> = vec![
            ScalarValue::Int64(Some(125)),
            ScalarValue::Int64(Some(200_000_000)),
        ]
        .into_iter()
        .map(datafusion::logical_expr::ColumnarValue::Scalar)
        .collect();
        let r = udf.invoke_with_args(ScalarFunctionArgs {
            args: cvs,
            arg_fields: vec![],
            number_rows: 1,
            return_field: std::sync::Arc::new(
                datafusion::arrow::datatypes::Field::new(
                    "o",
                    datafusion::arrow::datatypes::DataType::Utf8,
                    true,
                ),
            ),
            config_options: std::sync::Arc::new(
                datafusion::config::ConfigOptions::default(),
            ),
        });
        let err = r.expect_err("3B×2e8=600MB 超限必须报错（max_allowed_packet）");
        assert!(
            err.to_string().contains("max_allowed_packet"),
            "错误须为 max_allowed_packet 语义: {err}"
        );
    }
}

/// MySQL `repeat(x, n)` 覆盖（BATCH-16 第二批，2026-09-21）：DF 内置 repeat
/// 存在但类型严格（`Function 'repeat' requires String`——Int64/Binary 输入直接
/// 拒绝）。MySQL 语义：数字→十进制字符串、hex 字面量→字节串，隐式转字符串
/// 后重复；NULL 任一参 → NULL。同名注册覆盖内置（round 先例）。
#[cfg(feature = "datafusion-integration")]
pub fn repeat_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(repeat_udf_impl::RepeatUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod repeat_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct RepeatUdf {
        signature: Signature,
    }

    impl RepeatUdf {
        pub fn new() -> Self {
            RepeatUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for RepeatUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    /// 标量 → MySQL 隐式字符串语义
    fn to_mysql_string(v: &ScalarValue) -> Option<String> {
        match v {
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => Some(s.clone()),
            ScalarValue::Binary(Some(bs)) => {
                Some(String::from_utf8_lossy(bs).into_owned())
            }
            ScalarValue::Int8(Some(x)) => Some(x.to_string()),
            ScalarValue::Int16(Some(x)) => Some(x.to_string()),
            ScalarValue::Int32(Some(x)) => Some(x.to_string()),
            ScalarValue::Int64(Some(x)) => Some(x.to_string()),
            ScalarValue::UInt8(Some(x)) => Some(x.to_string()),
            ScalarValue::UInt16(Some(x)) => Some(x.to_string()),
            ScalarValue::UInt32(Some(x)) => Some(x.to_string()),
            ScalarValue::UInt64(Some(x)) => Some(x.to_string()),
            ScalarValue::Float32(Some(x)) => Some(x.to_string()),
            ScalarValue::Float64(Some(x)) => Some(x.to_string()),
            _ => None,
        }
    }

    fn repeat_of(args: &[ScalarValue]) -> Result<ScalarValue> {
        // NULL 任一参 → NULL
        if args.iter().any(|v| match v {
            ScalarValue::Utf8(None) | ScalarValue::LargeUtf8(None) => true,
            ScalarValue::Int64(None) => true,
            _ => false,
        }) {
            return Ok(ScalarValue::Utf8(None));
        }
        let s = to_mysql_string(&args[0])
            .ok_or_else(|| {
                DataFusionError::Execution(format!(
                    "repeat() unsupported arg type: {:?}",
                    args[0].data_type()
                ))
            })?;
        let n = match &args.get(1) {
            Some(ScalarValue::Int64(Some(n))) => *n,
            Some(ScalarValue::Int32(Some(n))) => *n as i64,
            Some(ScalarValue::UInt64(Some(n))) => *n as i64,
            Some(ScalarValue::Utf8(Some(t))) => t.trim().parse::<i64>().unwrap_or(0),
            _ => return Ok(ScalarValue::Utf8(None)),
        };
        if n <= 0 {
            return Ok(ScalarValue::Utf8(Some(String::new())));
        }
        // MySQL max_allowed_packet 语义（默认 64MiB）：结果超限报错而非
        // 物化。防 DoS（BATCH-49 崩溃实证：tidb issues.slt 的
        // REPEAT(0125, 200000000) 无界分配 → 进程 abort，SLT expected
        // 本就是 Error）。checked_mul 防 len×n 溢出回绕成荒谬容量。
        const REPEAT_MAX_OUT_BYTES: usize = 64 * 1024 * 1024;
        let total = s.len().checked_mul(n as usize).ok_or_else(|| {
            DataFusionError::Execution(
                "repeat() count * length overflows usize".to_string(),
            )
        })?;
        if total > REPEAT_MAX_OUT_BYTES {
            return Err(DataFusionError::Execution(format!(
                "repeat() result of {} bytes exceeds max_allowed_packet ({} bytes)",
                total, REPEAT_MAX_OUT_BYTES
            )));
        }
        let mut out = String::with_capacity(s.len() * n as usize);
        for _ in 0..n {
            out.push_str(&s);
        }
        Ok(ScalarValue::Utf8(Some(out)))
    }

    impl ScalarUDFImpl for RepeatUdf {
        fn name(&self) -> &str {
            "repeat"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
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
            let rows = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => (0..len)
                        .map(|_| Ok(s.clone()))
                        .collect::<Result<Vec<_>>>(),
                    ColumnarValue::Array(arr) => {
                        (0..arr.len())
                            .map(|i| ScalarValue::try_from_array(arr, i))
                            .collect()
                    }
                })
                .collect::<Result<Vec<Vec<_>>>>()?;
            let mut outs = Vec::with_capacity(len);
            for i in 0..len {
                let row_args: Vec<ScalarValue> = rows.iter().map(|c| c[i].clone()).collect();
                outs.push(match repeat_of(&row_args)? {
                    ScalarValue::Utf8(s) => s,
                    other => {
                        return Err(DataFusionError::Execution(format!(
                            "repeat() unexpected scalar: {:?}",
                            other
                        )))
                    }
                });
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::StringArray::from(outs),
            )))
        }
    }
}
