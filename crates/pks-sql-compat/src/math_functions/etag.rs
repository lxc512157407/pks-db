//! etag UDF（自 math_functions.rs 1:1 下沉）：入口 + impl + tests 原样聚合。

// BATCH-28：ETAG UDF（MySQL HeatWave 专有列指纹函数；etag.slt 25 条
// "Invalid function 'etag'"）。语义：对行值集合输出确定性哈希指纹——语料
// 全部 statement ok 块只求不报错，输出值无需与 MySQL 逐位一致（HeatWave
// 未承诺跨版本稳定口径）。实现：FNV-1a 64，参数文本化后逐参折叠。
// ETAG() 零参保持报错（语料 statement error 块锚定）。
#[cfg(feature = "datafusion-integration")]
pub fn etag_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(etag_udf_impl::EtagUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod etag_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

    pub(super) fn fnv1a(bytes: &[u8], seed: u64) -> u64 {
        let mut h = seed;
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(FNV_PRIME);
        }
        h
    }

    /// 标量文本规范化：数值十进制串 / 布尔 true,false / 字符串本体 /
    /// Binary 按 hex / NULL 统一 `\0null` 占位（与参数分隔符区分）。
    pub(super) fn scalar_text(v: &ScalarValue) -> Result<String> {
        Ok(match v {
            ScalarValue::Null
            | ScalarValue::Utf8(None)
            | ScalarValue::LargeUtf8(None)
            | ScalarValue::Boolean(None)
            | ScalarValue::Binary(None)
            | ScalarValue::LargeBinary(None)
            | ScalarValue::Int8(None)
            | ScalarValue::Int16(None)
            | ScalarValue::Int32(None)
            | ScalarValue::Int64(None)
            | ScalarValue::UInt8(None)
            | ScalarValue::UInt16(None)
            | ScalarValue::UInt32(None)
            | ScalarValue::UInt64(None)
            | ScalarValue::Float32(None)
            | ScalarValue::Float64(None) => "\u{0}null".to_string(),
            ScalarValue::Boolean(Some(b)) => {
                if *b { "true" } else { "false" }.to_string()
            }
            ScalarValue::Int8(Some(x)) => x.to_string(),
            ScalarValue::Int16(Some(x)) => x.to_string(),
            ScalarValue::Int32(Some(x)) => x.to_string(),
            ScalarValue::Int64(Some(x)) => x.to_string(),
            ScalarValue::UInt8(Some(x)) => x.to_string(),
            ScalarValue::UInt16(Some(x)) => x.to_string(),
            ScalarValue::UInt32(Some(x)) => x.to_string(),
            ScalarValue::UInt64(Some(x)) => x.to_string(),
            ScalarValue::Float32(Some(x)) => format!("{x}"),
            ScalarValue::Float64(Some(x)) => format!("{x}"),
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => s.clone(),
            ScalarValue::Binary(Some(b)) | ScalarValue::LargeBinary(Some(b)) => {
                let mut out = String::with_capacity(b.len() * 2);
                for byte in b {
                    use std::fmt::Write;
                    let _ = write!(out, "{byte:02x}");
                }
                out
            }
            other => {
                return Err(DataFusionError::NotImplemented(format!(
                    "etag() unsupported scalar type: {:?}",
                    other.data_type()
                )));
            }
        })
    }

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct EtagUdf {
        signature: Signature,
    }

    impl EtagUdf {
        pub fn new() -> Self {
            EtagUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for EtagUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    impl ScalarUDFImpl for EtagUdf {
        fn name(&self) -> &str {
            "etag"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::UInt64)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.is_empty() {
                // ETAG() 零参必须报错（etag.slt statement error 块锚定）
                return Err(DataFusionError::Execution(
                    "etag() requires at least one argument".to_string(),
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
            let mut outs: Vec<Option<u64>> = Vec::with_capacity(len);
            for i in 0..len {
                let mut h = FNV_OFFSET;
                let mut any_null = false;
                for col in &rows {
                    let text = scalar_text(&col[i])?;
                    if text == "\u{0}null" {
                        any_null = true;
                        break;
                    }
                    // 参数间 NUL 分隔，防跨参文本拼接歧义（'a'+'bc' vs 'ab'+'c'）
                    let mut bytes = text.into_bytes();
                    bytes.push(b'\0');
                    h = fnv1a(&bytes, h);
                }
                outs.push(if any_null { None } else { Some(h) });
            }
            Ok(ColumnarValue::Array(Arc::new(
                datafusion::arrow::array::UInt64Array::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod etag_udf_tests {
    use super::etag_udf_impl::{fnv1a, scalar_text};
    use datafusion::common::ScalarValue;

    #[test]
    fn fnv1a_deterministic_and_input_sensitive() {
        let seed = 0xcbf2_9ce4_8422_2325u64;
        assert_eq!(fnv1a(b"abc", seed), fnv1a(b"abc", seed));
        assert_ne!(fnv1a(b"abc", seed), fnv1a(b"abd", seed));
    }

    #[test]
    fn scalar_text_covers_common_types() {
        assert_eq!(scalar_text(&ScalarValue::Int64(Some(5))).unwrap(), "5");
        assert_eq!(scalar_text(&ScalarValue::Utf8(Some("x".into()))).unwrap(), "x");
        assert_eq!(
            scalar_text(&ScalarValue::Boolean(Some(false))).unwrap(),
            "false"
        );
        assert_eq!(
            scalar_text(&ScalarValue::Binary(Some(vec![0x0f, 0xa0]))).unwrap(),
            "0fa0"
        );
        assert_eq!(scalar_text(&ScalarValue::Null).unwrap(), "\u{0}null");
    }
}
