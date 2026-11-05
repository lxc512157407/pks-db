//! PG `normalize(text [, form])` —— Unicode 规范化（NFC / NFD / NFKC / NFKD）。
//!
//! DataFusion 无同名函数；`form` 在 PG 里是裸关键字（`normalize(x, NFC)`），
//! 由改写层 `rewrite_normalize_forms` 转为字符串字面量后送到本 UDF。
//! 求值复用 `unicode-normalization`（已在依赖树，非新增外部生态），
//! 语义与 PG 的 `unicode_normalize` 一致：默认 NFC；非法 form 运行时报错。
//!
//! 边界：`IS [NFC] NORMALIZED` 谓词属 sqlparser AST 节点（IsNormalized），
//! 本模块不处理，仍由执行层如实报错。

use unicode_normalization::UnicodeNormalization;

/// 按 PG form 名规范化文本。返回 `None` = form 非法（调用方转执行错误）。
pub fn pks_normalize_eval(text: &str, form: Option<&str>) -> Option<String> {
    let form = form.unwrap_or("NFC");
    Some(match form.to_ascii_uppercase().as_str() {
        "NFC" => text.nfc().collect(),
        "NFD" => text.nfd().collect(),
        "NFKC" => text.nfkc().collect(),
        "NFKD" => text.nfkd().collect(),
        _ => return None,
    })
}

#[cfg(feature = "datafusion-integration")]
pub mod udf {
    use super::pks_normalize_eval;
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result as DfResult, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, TypeSignature, Volatility,
    };

    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    pub struct PksNormalizeUdf {
        sig: Signature,
    }

    impl PksNormalizeUdf {
        pub fn new() -> Self {
            Self {
                sig: Signature::one_of(
                    vec![TypeSignature::Any(1), TypeSignature::Any(2)],
                    Volatility::Immutable,
                ),
            }
        }
    }

    impl ScalarUDFImpl for PksNormalizeUdf {
        fn name(&self) -> &str {
            "normalize"
        }
        fn signature(&self) -> &Signature {
            &self.sig
        }
        fn return_type(&self, _t: &[DataType]) -> DfResult<DataType> {
            Ok(DataType::Utf8)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> DfResult<ColumnarValue> {
            let vals: Vec<ScalarValue> = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => Ok(s.clone()),
                    ColumnarValue::Array(arr) if arr.len() == 1 => {
                        ScalarValue::try_from_array(arr, 0)
                    }
                    ColumnarValue::Array(_) => Err(DataFusionError::NotImplemented(
                        "normalize on array column not supported".to_string(),
                    )),
                })
                .collect::<Result<_, _>>()?;
            if vals.is_empty() || vals.len() > 2 {
                return Err(DataFusionError::Execution(format!(
                    "normalize() takes 1 or 2 arguments, got {}",
                    vals.len()
                )));
            }
            let get = |i: usize| -> Option<String> {
                match vals.get(i) {
                    Some(ScalarValue::Utf8(s)) => s.clone(),
                    Some(ScalarValue::LargeUtf8(s)) => s.clone(),
                    Some(ScalarValue::Utf8View(s)) => s.clone(),
                    _ => None,
                }
            };
            let text = get(0);
            let Some(text) = text else {
                // SQL NULL 传播：任一实参为 NULL → 结果 NULL
                return Ok(ColumnarValue::Scalar(ScalarValue::Utf8(None)));
            };
            let form = if vals.len() == 2 { get(1) } else { None };
            // 二参为 NULL 时 PG 返回 NULL；非法 form 报运行时错误（语料
            // unicode.slt `SELECT "normalize"('abc','def')` 期望 statement error）
            if vals.len() == 2 && form.is_none() {
                if matches!(vals.get(1), Some(ScalarValue::Utf8(None) | ScalarValue::Null)) {
                    return Ok(ColumnarValue::Scalar(ScalarValue::Utf8(None)));
                }
            }
            match pks_normalize_eval(&text, form.as_deref()) {
                Some(s) => Ok(ColumnarValue::Scalar(ScalarValue::Utf8(Some(s)))),
                None => Err(DataFusionError::Execution(format!(
                    "invalid Unicode normalization form: {}",
                    form.as_deref().unwrap_or("")
                ))),
            }
        }
    }

    pub fn pks_normalize_udf() -> datafusion::logical_expr::ScalarUDF {
        datafusion::logical_expr::ScalarUDF::new_from_impl(PksNormalizeUdf::new())
    }
}

#[cfg(feature = "datafusion-integration")]
pub use udf::pks_normalize_udf;

#[cfg(test)]
mod tests {
    use super::pks_normalize_eval;

    #[test]
    fn nfc_composes_and_nfd_decomposes() {
        // unicode.slt: U&'\0061\0308bc' → NFC = U&'\00E4bc'
        assert_eq!(pks_normalize_eval("a\u{0308}bc", None), Some("\u{00E4}bc".to_string()));
        assert_eq!(
            pks_normalize_eval("\u{00E4}bc", Some("NFD")),
            Some("a\u{0308}bc".to_string())
        );
        assert_eq!(
            pks_normalize_eval("a\u{0308}\u{24D1}c", Some("NFC")),
            Some("\u{00E4}\u{24D1}c".to_string())
        );
        // 兼容分解：⒑ (U+24D1) → "1"
        assert_eq!(
            pks_normalize_eval("a\u{0308}\u{24D1}c", Some("NFKC")),
            Some("\u{00E4}bc".to_string())
        );
    }

    #[test]
    fn empty_and_invalid_form() {
        assert_eq!(pks_normalize_eval("", None), Some(String::new()));
        assert_eq!(pks_normalize_eval("abc", Some("def")), None);
        assert_eq!(pks_normalize_eval("abc", Some("nfd")), Some("abc".to_string()));
    }
}
