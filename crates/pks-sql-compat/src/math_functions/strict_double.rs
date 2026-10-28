//! strict_double UDF（BATCH-142 §三②收口）：MySQL 严格模式（默认
//! STRICT_TRANS_TABLES）的**写路径**串→数数值化语义——非数值文本报
//! ERROR 1292 Truncated incorrect DOUBLE（整句拒执行），读路径容忍截断
//! 仅警告（COALESCE(TRY_CAST..,0) 路径已对齐）。真 MySQL 实测锚：
//! `UPDATE t SET .. WHERE name=75`（name 含 'abc'）→ 1292 回滚；
//! `SELECT .. WHERE name=75` → 容忍返回命中行。
//!
//! 改写面：dialect_rewrite 在 UPDATE/DELETE 的 WHERE 里把串列数值比较
//! 包成 `strict_double(col)`（SELECT 保持 COALESCE 宽松形态）——错误在
//! DF 求值期抛出 = 语句失败 = 不落库，与 MySQL 回滚语义同构。

/// MySQL 严格模式串数值化：非数值文本 → Err("1292 Truncated incorrect
/// DOUBLE value: '<文本>'")；NULL 透传 NULL；数值文本 → f64。
#[cfg(feature = "datafusion-integration")]
pub fn strict_double_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(strict_double_impl::StrictDoubleUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod strict_double_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct StrictDoubleUdf {
        signature: Signature,
    }

    impl StrictDoubleUdf {
        pub fn new() -> Self {
            StrictDoubleUdf {
                signature: Signature::uniform(1, vec![DataType::Utf8], Volatility::Immutable),
            }
        }
    }

    /// 单值判定：数值文本（含前后空白、可选正负号）→ Some(f64)；NULL → None；
    /// 其余 → Err(1292 文案，含原始文本)。
    pub(super) fn strict_of_scalar(v: &ScalarValue) -> Result<Option<f64>> {
        let s = match v {
            ScalarValue::Utf8(s) | ScalarValue::LargeUtf8(s) => s.clone(),
            other => {
                return Err(DataFusionError::Execution(format!(
                    "strict_double() unsupported arg type: {:?}",
                    other.data_type()
                )));
            }
        };
        let Some(s) = s else {
            return Ok(None); // NULL 透传（比较面 NULL 即 NULL）
        };
        // 数值形态判定：trim 后可 parse f64 且不含 inf/nan 字面（MySQL 对
        // 'inf'/'nan' 文本同样报 1292——它们不是数字字面量）
        let t = s.trim();
        let ok = t.parse::<f64>().map(|f| f.is_finite()).unwrap_or(false);
        if ok {
            Ok(Some(t.parse::<f64>().unwrap()))
        } else {
            Err(DataFusionError::Execution(format!(
                "1292 (22007): Truncated incorrect DOUBLE value: '{t}'"
            )))
        }
    }

    impl ScalarUDFImpl for StrictDoubleUdf {
        fn name(&self) -> &str {
            "strict_double"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Float64)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            // 逐值求值（列引用是语料主力形态；标量广播 len=1）
            let rows: Vec<Vec<ScalarValue>> = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => Ok((0..1).map(|_| s.clone()).collect::<Vec<_>>()),
                    ColumnarValue::Array(arr) => (0..arr.len())
                        .map(|i| ScalarValue::try_from_array(arr, i))
                        .collect::<Result<Vec<_>, _>>(),
                })
                .collect::<Result<Vec<_>, _>>()?;
            let n = rows.first().map(|r| r.len()).unwrap_or(0);
            let mut outs: Vec<Option<f64>> = Vec::with_capacity(n);
            for i in 0..n {
                outs.push(strict_of_scalar(&rows[0][i])?);
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::Float64Array::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod tests {
    use super::strict_double_impl::strict_of_scalar;
    use datafusion::common::ScalarValue;

    #[test]
    fn numeric_text_passes() {
        assert_eq!(
            strict_of_scalar(&ScalarValue::Utf8(Some("75".into()))).unwrap(),
            Some(75.0)
        );
        assert_eq!(
            strict_of_scalar(&ScalarValue::Utf8(Some(" 3.5 ".into()))).unwrap(),
            Some(3.5)
        );
    }
    #[test]
    fn null_passes() {
        assert_eq!(strict_of_scalar(&ScalarValue::Utf8(None)).unwrap(), None);
    }
    #[test]
    fn non_numeric_errors_1292() {
        let e = strict_of_scalar(&ScalarValue::Utf8(Some("abc".into()))).unwrap_err();
        assert!(e.to_string().contains("Truncated incorrect DOUBLE"), "{e}");
        assert!(e.to_string().contains("1292"), "{e}");
        // inf/nan 文本同样拒（MySQL 非数字字面量口径）
        assert!(strict_of_scalar(&ScalarValue::Utf8(Some("inf".into()))).is_err());
        assert!(strict_of_scalar(&ScalarValue::Utf8(Some("nan".into()))).is_err());
    }
}
