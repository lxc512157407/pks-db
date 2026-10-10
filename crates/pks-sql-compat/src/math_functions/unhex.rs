//! unhex UDF（自 math_functions.rs 1:1 下沉）：入口 + impl + tests 原样聚合。

/// MySQL `unhex(str)`：十六进制字符串 → 二进制字节串。DF 无此函数（encoding
/// 模块只有 encode/decode）。MySQL 语义：奇数长度前补 0；非法 hex 字符 → NULL。
/// 返回口径：hex 解码字节按 UTF-8 有损渲染为字符串（SLT 文本协议消费面）；
/// 解码失败（非法字符）返回 NULL 对齐 MySQL。
#[cfg(feature = "datafusion-integration")]
pub fn unhex_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(unhex_udf_impl::UnhexUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod unhex_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct UnhexUdf {
        signature: Signature,
    }

    impl UnhexUdf {
        pub fn new() -> Self {
            UnhexUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for UnhexUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    pub(super) fn unhex_of_scalar(v: &ScalarValue) -> Result<ScalarValue> {
        let s = match v {
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => s,
            // NULL / 非字符串 → NULL（MySQL unhex(NULL)=NULL）
            _ => return Ok(ScalarValue::Utf8(None)),
        };
        let padded = if s.len() % 2 == 1 {
            format!("0{s}")
        } else {
            s.clone()
        };
        let mut bytes = Vec::with_capacity(padded.len() / 2);
        let chars: Vec<char> = padded.chars().collect();
        for pair in chars.chunks(2) {
            let hi = pair[0].to_digit(16);
            let lo = pair.get(1).and_then(|c| c.to_digit(16));
            match (hi, lo) {
                (Some(h), Some(l)) => bytes.push((h * 16 + l) as u8),
                // 非法 hex 字符 → NULL（MySQL 语义，不报错）
                _ => return Ok(ScalarValue::Utf8(None)),
            }
        }
        // 有损 UTF-8：无效序列按 U+FFFD 渲染（文本协议口径；二进制保真非本面目标）
        Ok(ScalarValue::Utf8(Some(
            String::from_utf8_lossy(&bytes).into_owned(),
        )))
    }

    impl ScalarUDFImpl for UnhexUdf {
        fn name(&self) -> &str {
            "unhex"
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
                // 多参拼接（对齐 hex 的 variadic 口径；单参是语料主力形态）
                let mut merged = String::new();
                let mut is_null = false;
                for col in &rows {
                    match unhex_of_scalar(&col[i])? {
                        ScalarValue::Utf8(Some(s)) => merged.push_str(&s),
                        ScalarValue::Utf8(None) => is_null = true,
                        other => {
                            return Err(DataFusionError::Execution(format!(
                                "unhex() unexpected scalar: {:?}",
                                other
                            )))
                        }
                    }
                }
                if is_null {
                    outs.push(None);
                } else {
                    outs.push(Some(merged));
                }
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::StringArray::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod unhex_udf_tests {
    use super::unhex_udf_impl::unhex_of_scalar;
    use datafusion::common::ScalarValue;

    #[test]
    fn unhex_basic_decode() {
        // '4D7953514C' → "MySQL"（binary.slt 语料主力形态同族）
        let v = unhex_of_scalar(&ScalarValue::Utf8(Some("4D7953514C".into()))).unwrap();
        assert_eq!(v, ScalarValue::Utf8(Some("MySQL".into())));
    }

    #[test]
    fn unhex_odd_length_pads_leading_zero() {
        // 奇数位：MySQL 前补 0——'A' → 0x0A → \n
        let v = unhex_of_scalar(&ScalarValue::Utf8(Some("A".into()))).unwrap();
        assert_eq!(v, ScalarValue::Utf8(Some("\n".into())));
    }

    #[test]
    fn unhex_invalid_char_yields_null() {
        // 非法 hex 字符 → NULL（MySQL 语义，不报错）
        let v = unhex_of_scalar(&ScalarValue::Utf8(Some("ZZ".into()))).unwrap();
        assert_eq!(v, ScalarValue::Utf8(None));
    }

    #[test]
    fn unhex_null_input_yields_null() {
        let v = unhex_of_scalar(&ScalarValue::Utf8(None)).unwrap();
        assert_eq!(v, ScalarValue::Utf8(None));
    }
}
