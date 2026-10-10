//! format UDF（自 math_functions.rs 1:1 下沉）：入口 + impl + tests 原样聚合。

// BATCH-29：FORMAT UDF（MySQL FORMAT(x, d) 千分位格式化，fulltext_order_by 6 +
// etag 1 = 7 处 "Invalid function 'format'"）。语义：数字 → `#,###,###.##` 形态
// （d 位小数四舍五入，负数保负号）；NULL → NULL。语料 FORMAT(MATCH(...),6) /
// FORMAT(AVG(salary),2) 全部 statement ok 块，只需确定性合理输出。
// （SAP DB 方言的 FORMAT(date,'%Y') 是 DATE_FORMAT 语义混用，不在本 UDF 面。）
#[cfg(feature = "datafusion-integration")]
pub fn format_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(format_udf_impl::FormatUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod format_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    pub(super) fn format_of(x: f64, d: i64) -> String {
        let d = d.clamp(0, 30) as i32;
        // MySQL FORMAT 半远离零舍入（Rust {:.d} 是半到偶：FORMAT(0.5,0)='1'
        // 而非 '0'）——先按 10^d 手动舍入再格式化
        let factor = 10f64.powi(d);
        let rounded = if x >= 0.0 { x * factor + 0.5 } else { x * factor - 0.5 }.trunc() / factor;
        let rounded = format!("{:.*}", d as usize, rounded);
        // 符号分离 + 整数部分插千分位
        let (sign, body) = match rounded.strip_prefix('-') {
            Some(rest) => ("-", rest.to_string()),
            None => ("", rounded),
        };
        let (int_part, frac_part) = match body.split_once('.') {
            Some((i, f)) => (i.to_string(), Some(f.to_string())),
            None => (body, None),
        };
        let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3);
        let bytes = int_part.as_bytes();
        for (idx, ch) in int_part.chars().enumerate() {
            if idx > 0 && (bytes.len() - idx) % 3 == 0 {
                grouped.push(',');
            }
            grouped.push(ch);
        }
        match frac_part {
            Some(f) => format!("{sign}{grouped}.{f}"),
            None => format!("{sign}{grouped}"),
        }
    }

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct FormatUdf {
        signature: Signature,
    }

    impl FormatUdf {
        pub fn new() -> Self {
            FormatUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for FormatUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    impl ScalarUDFImpl for FormatUdf {
        fn name(&self) -> &str {
            "format"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.len() != 2 {
                return Err(DataFusionError::Execution(
                    "format() requires exactly 2 arguments (number, decimals)".to_string(),
                ));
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
            let rows = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => {
                        (0..len).map(|_| Ok(s.clone())).collect::<Result<Vec<_>>>()
                    }
                    ColumnarValue::Array(arr) => (0..arr.len())
                        .map(|i| ScalarValue::try_from_array(arr, i))
                        .collect(),
                })
                .collect::<Result<Vec<Vec<_>>>>()?;
            let mut outs: Vec<Option<String>> = Vec::with_capacity(len);
            for i in 0..len {
                let x = match &rows[0][i] {
                    ScalarValue::Float64(Some(v)) => *v,
                    ScalarValue::Float32(Some(v)) => f64::from(*v),
                    ScalarValue::Int64(Some(v)) => *v as f64,
                    ScalarValue::Int32(Some(v)) => i64::from(*v) as f64,
                    ScalarValue::Int16(Some(v)) => i64::from(*v) as f64,
                    ScalarValue::Int8(Some(v)) => i64::from(*v) as f64,
                    ScalarValue::UInt64(Some(v)) => *v as f64,
                    ScalarValue::UInt32(Some(v)) => u64::from(*v) as f64,
                    ScalarValue::Utf8(Some(s)) => match s.parse::<f64>() {
                        Ok(v) => v,
                        Err(_) => {
                            outs.push(None);
                            continue;
                        }
                    },
                    _ if rows[0][i].is_null() => {
                        outs.push(None);
                        continue;
                    }
                    other => {
                        return Err(DataFusionError::Execution(format!(
                            "format() unsupported number type: {:?}",
                            other.data_type()
                        )));
                    }
                };
                let d = match &rows[1][i] {
                    ScalarValue::Int64(Some(v)) => *v,
                    ScalarValue::Int32(Some(v)) => i64::from(*v),
                    _ if rows[1][i].is_null() => {
                        outs.push(None);
                        continue;
                    }
                    other => {
                        return Err(DataFusionError::Execution(format!(
                            "format() unsupported decimals type: {:?}",
                            other.data_type()
                        )));
                    }
                };
                outs.push(Some(format_of(x, d)));
            }
            Ok(ColumnarValue::Array(Arc::new(
                datafusion::arrow::array::StringArray::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod format_udf_tests {
    use super::format_udf_impl::format_of;

    #[test]
    fn format_thousands_separator() {
        assert_eq!(format_of(1234567.891, 2), "1,234,567.89");
        assert_eq!(format_of(1.0, 6), "1.000000");
        assert_eq!(format_of(0.5, 0), "1");
        assert_eq!(format_of(-9876543.21, 2), "-9,876,543.21");
        assert_eq!(format_of(999.999, 2), "1,000.00");
    }
}
