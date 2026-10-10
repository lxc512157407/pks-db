//! hex UDF（自 math_functions.rs 1:1 下沉）：入口 + impl + tests 原样聚合。

/// MySQL `hex(x)`：
/// - 整数参数 → 该数的十六进制（大写、无 0x 前缀；负数按 i64 补码十六进制）
/// - 字符串参数 → 每字节的十六进制（UTF-8 字节序）
/// DF 内置无此函数（有 `to_hex`，小写且仅整数——MySQL 语料 pinned 大写）。
#[cfg(feature = "datafusion-integration")]
pub fn hex_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(hex_udf_impl::HexUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod hex_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct HexUdf {
        signature: Signature,
    }

    impl HexUdf {
        pub fn new() -> Self {
            HexUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for HexUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    pub(super) fn hex_of_scalar(v: &ScalarValue) -> Result<String> {
        // NULL 输入 → "NULL"（返回类型固定 Utf8 的降级口径；MySQL hex(NULL)=NULL，
        // SLT 语料以 statement ok 为主，文本 NULL 是最接近的显式形态）
        if v.is_null() {
            return Ok("NULL".to_string());
        }
        match v {
            ScalarValue::Int8(Some(x)) => Ok(format!("{:X}", *x as i64 as u64)),
            ScalarValue::Int16(Some(x)) => Ok(format!("{:X}", *x as i64 as u64)),
            ScalarValue::Int32(Some(x)) => Ok(format!("{:X}", *x as i64 as u64)),
            ScalarValue::Int64(Some(x)) => Ok(format!("{:X}", *x as u64)),
            ScalarValue::UInt8(Some(x)) => Ok(format!("{:X}", x)),
            ScalarValue::UInt16(Some(x)) => Ok(format!("{:X}", x)),
            ScalarValue::UInt32(Some(x)) => Ok(format!("{:X}", x)),
            ScalarValue::UInt64(Some(x)) => Ok(format!("{:X}", x)),
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
                Ok(s.bytes().map(|b| format!("{:02X}", b)).collect())
            }
            ScalarValue::Binary(Some(bs)) => {
                Ok(bs.iter().map(|b| format!("{:02X}", b)).collect())
            }
            other => Err(DataFusionError::Execution(format!(
                "hex() unsupported arg type: {:?}",
                other.data_type()
            ))),
        }
    }

    impl ScalarUDFImpl for HexUdf {
        fn name(&self) -> &str {
            "hex"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            // 列引用（数组形态）按行逐值求值——hex(col) 是语料主力形态
            let arrays: Vec<Option<&dyn std::any::Any>> = Vec::new();
            let _ = arrays;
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
                let mut out = String::new();
                for col in &rows {
                    out.push_str(&hex_of_scalar(&col[i])?);
                }
                outs.push(out);
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::StringArray::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod hex_udf_tests {
    use super::hex_udf_impl::hex_of_scalar;
    use datafusion::common::ScalarValue;

    #[test]
    fn hex_int_forms() {
        assert_eq!(hex_of_scalar(&ScalarValue::Int64(Some(255))).unwrap(), "FF");
        assert_eq!(hex_of_scalar(&ScalarValue::Int64(Some(10))).unwrap(), "A");
        assert_eq!(hex_of_scalar(&ScalarValue::Int32(Some(16))).unwrap(), "10");
        // 负数按补码（MySQL 口径）
        assert_eq!(
            hex_of_scalar(&ScalarValue::Int64(Some(-1))).unwrap(),
            "FFFFFFFFFFFFFFFF"
        );
    }

    #[test]
    fn hex_string_bytes() {
        assert_eq!(
            hex_of_scalar(&ScalarValue::Utf8(Some("abc".to_string()))).unwrap(),
            "616263"
        );
        assert_eq!(
            hex_of_scalar(&ScalarValue::Utf8(Some("5".to_string()))).unwrap(),
            "35"
        );
    }
}
