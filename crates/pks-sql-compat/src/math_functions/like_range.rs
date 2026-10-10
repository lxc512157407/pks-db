//! like_range UDF（自 math_functions.rs 1:1 下沉）：入口 + impl + tests 原样聚合。

// BATCH-28：LIKE_RANGE_MIN / LIKE_RANGE_MAX UDF（MySQL 内部函数，MyISAM 模式
// 范围扫描边界计算；ctype_like_range.slt 25 条 v1 视图级联源头——视图体引用
// 此函数，建视图即失败）。语义（MySQL 参考实现 my_wildcmp 家族）：
// - 第二参是"结果字节长度"提示（pad 到该长度：min 补 0x00，max 补 0xFF）
// - 反斜杠转义字符按字面取
// - min：通配符（_ %）处截断
// - max：_ 补 0xFF 继续，% 截断
// 语料全部 statement ok 块无 pinned 期望（原 .test 输出被 --replace 柱状化），
// 只求确定性合理输出，不与 MySQL 逐字节对账。
#[cfg(feature = "datafusion-integration")]
pub fn like_range_min_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(
        like_range_udf_impl::LikeRangeUdf::new(like_range_udf_impl::BoundKind::Min),
    )
}

#[cfg(feature = "datafusion-integration")]
pub fn like_range_max_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(
        like_range_udf_impl::LikeRangeUdf::new(like_range_udf_impl::BoundKind::Max),
    )
}

#[cfg(feature = "datafusion-integration")]
mod like_range_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum BoundKind {
        Min,
        Max,
    }

    pub(super) fn like_range_of(pattern: &str, out_len: usize, kind: BoundKind) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::with_capacity(out_len);
        let mut escaped = false;
        for &b in pattern.as_bytes() {
            if escaped {
                // 反斜杠转义的下一字符按字面取（含 \% \_ \\）
                out.push(b);
                escaped = false;
                continue;
            }
            match b {
                b'\\' => escaped = true,
                b'%' => break,
                b'_' => match kind {
                    // min：_ 处即达下界（任意串 ≥ 前缀 + 0x00...）
                    BoundKind::Min => break,
                    // max：_ 换 0xFF 继续推上界
                    BoundKind::Max => out.push(0xFF),
                },
                other => out.push(other),
            }
        }
        // pad 到声明长度（min 补最小字节，max 补最大字节）
        let pad = match kind {
            BoundKind::Min => 0x00u8,
            BoundKind::Max => 0xFFu8,
        };
        while out.len() < out_len {
            out.push(pad);
        }
        out.truncate(out_len);
        out
    }

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct LikeRangeUdf {
        name: &'static str,
        signature: Signature,
        kind: BoundKind,
    }

    impl LikeRangeUdf {
        pub fn new(kind: BoundKind) -> Self {
            LikeRangeUdf {
                name: match kind {
                    BoundKind::Min => "like_range_min",
                    BoundKind::Max => "like_range_max",
                },
                signature: Signature::variadic_any(Volatility::Immutable),
                kind,
            }
        }
    }

    impl ScalarUDFImpl for LikeRangeUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            // MySQL 返回 VARBINARY（调用方 HEX() 渲染）——PKS Binary 面
            Ok(DataType::Binary)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.len() != 2 {
                return Err(DataFusionError::Execution(format!(
                    "{}() requires exactly 2 arguments (pattern, len)",
                    self.name
                )));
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
            let mut outs: Vec<Option<Vec<u8>>> = Vec::with_capacity(len);
            for i in 0..len {
                let (pat, n) = match (&rows[0][i], &rows[1][i]) {
                    (ScalarValue::Utf8(Some(p)) | ScalarValue::LargeUtf8(Some(p)),
                     ScalarValue::Int64(Some(n))) => (p.clone(), *n as usize),
                    (ScalarValue::Binary(Some(p)) | ScalarValue::LargeBinary(Some(p)),
                     ScalarValue::Int64(Some(n))) => {
                        (String::from_utf8_lossy(p).into_owned(), *n as usize)
                    }
                    _ if rows[0][i].is_null() || rows[1][i].is_null() => {
                        outs.push(None);
                        continue;
                    }
                    other => {
                        return Err(DataFusionError::Execution(format!(
                            "{}() unsupported arg types: {:?}",
                            self.name,
                            [other.0.data_type(), other.1.data_type()]
                        )));
                    }
                };
                outs.push(Some(like_range_of(&pat, n, self.kind)));
            }
            Ok(ColumnarValue::Array(Arc::new(
                datafusion::arrow::array::BinaryArray::from_iter(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod like_range_udf_tests {
    use super::like_range_udf_impl::{like_range_of, BoundKind};

    #[test]
    fn min_truncates_at_wildcard() {
        assert_eq!(like_range_of("abc", 4, BoundKind::Min), b"abc\0");
        assert_eq!(like_range_of("a%c", 4, BoundKind::Min), b"a\0\0\0");
        assert_eq!(like_range_of("a_c", 4, BoundKind::Min), b"a\0\0\0");
    }

    #[test]
    fn max_ffills_wildcard_and_truncates_at_percent() {
        assert_eq!(like_range_of("abc", 4, BoundKind::Max), b"abc\xff");
        // _ 补 0xFF 后其后的字面字符继续参与上界推进（MySQL my_wildcmp 口径）
        assert_eq!(like_range_of("a_c", 4, BoundKind::Max), b"a\xffc\xff");
        // % 处直接截断上界（后缀丢弃），余位补 0xFF
        assert_eq!(like_range_of("a%c", 4, BoundKind::Max), b"a\xff\xff\xff");
    }

    #[test]
    fn escape_takes_literal() {
        assert_eq!(like_range_of("\\%", 2, BoundKind::Min), b"%\0");
        assert_eq!(like_range_of("\\\\", 2, BoundKind::Min), b"\\\0");
        assert_eq!(like_range_of("a\\_b", 4, BoundKind::Min), b"a_b\0");
    }

    #[test]
    fn output_length_is_respected() {
        assert_eq!(like_range_of("abcdef", 3, BoundKind::Min), b"abc");
        assert_eq!(like_range_of("abcdef", 3, BoundKind::Max), b"abc");
    }
}
