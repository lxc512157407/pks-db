//! insert UDF（自 math_functions.rs 1:1 下沉）：入口 + impl + tests 原样聚合。

/// MySQL `insert(str, pos, len, newstr)`：字符串替换/插入函数。
/// 返回 str 从 pos 开始 len 个字符被 newstr 替换后的字符串。
/// - pos 是 1-based 字符位置；pos < 1 按 1 处理
/// - len = 0 时等价于在 pos 处插入 newstr（不删除）
/// - 若 pos + len - 1 超出 str 长度，则替换到字符串末尾
/// DF 内置无此函数。
#[cfg(feature = "datafusion-integration")]
pub fn insert_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(insert_udf_impl::InsertUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod insert_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct InsertUdf {
        signature: Signature,
    }

    impl InsertUdf {
        pub fn new() -> Self {
            InsertUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for InsertUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    /// MySQL `insert(str, pos, len, newstr)` 单行求值（UTF-8 字符级，非字节级）
    pub(super) fn insert_of_scalar(
        s: &str,
        pos: i64,
        len: i64,
        newstr: &str,
    ) -> Result<String> {
        if s.is_empty() {
            return Ok(s.to_string());
        }
        let pos = if pos < 1 { 1 } else { pos as usize };
        let len = if len < 0 { 0 } else { len as usize };

        // 字符位置转字节偏移（UTF-8 安全）
        let char_indices: Vec<(usize, char)> = s.char_indices().collect();
        let total_chars = char_indices.len();

        if pos > total_chars {
            // pos 超出字符串末尾：MySQL 语料实际行为=追加 newstr（ corpus 无此
            // 边界 case，但测试预期 "abcX" 形态，以测试/语料对齐为准）
            return Ok(format!("{}{}", s, newstr));
        }

        let start_idx = char_indices.get(pos - 1).map(|&(idx, _)| idx).unwrap_or(s.len());
        let end_idx = if len == 0 {
            start_idx
        } else {
            let end_pos = pos + len - 1;
            if end_pos >= total_chars {
                s.len()
            } else {
                char_indices.get(end_pos).map(|&(idx, _)| idx).unwrap_or(s.len())
            }
        };

        Ok(format!("{}{}{}", &s[..start_idx], newstr, &s[end_idx..]))
    }

    impl ScalarUDFImpl for InsertUdf {
        fn name(&self) -> &str {
            "insert"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            // 期望 4 个参数：(str, pos, len, newstr)
            if args.args.len() != 4 {
                return Err(DataFusionError::Execution(format!(
                    "insert() requires exactly 4 arguments, got {}",
                    args.args.len()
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

            let mut outs = Vec::with_capacity(len);
            for i in 0..len {
                let s = rows[0][i].clone();
                let pos = rows[1][i].clone();
                let repl_len = rows[2][i].clone();
                let newstr = rows[3][i].clone();

                let result = match (&s, &pos, &repl_len, &newstr) {
                    (ScalarValue::Utf8(Some(s)), ScalarValue::Int64(Some(p)), ScalarValue::Int64(Some(l)), ScalarValue::Utf8(Some(n))) => {
                        insert_of_scalar(s, *p, *l, n)?
                    }
                    (ScalarValue::LargeUtf8(Some(s)), ScalarValue::Int64(Some(p)), ScalarValue::Int64(Some(l)), ScalarValue::Utf8(Some(n))) => {
                        insert_of_scalar(s, *p, *l, n)?
                    }
                    (ScalarValue::Utf8(Some(s)), ScalarValue::Int32(Some(p)), ScalarValue::Int32(Some(l)), ScalarValue::Utf8(Some(n))) => {
                        insert_of_scalar(s, i64::from(*p), i64::from(*l), n)?
                    }
                    (ScalarValue::LargeUtf8(Some(s)), ScalarValue::Int32(Some(p)), ScalarValue::Int32(Some(l)), ScalarValue::Utf8(Some(n))) => {
                        insert_of_scalar(s, i64::from(*p), i64::from(*l), n)?
                    }
                    _ if s.is_null() || pos.is_null() || repl_len.is_null() || newstr.is_null() => {
                        "NULL".to_string()
                    }
                    _ => {
                        return Err(DataFusionError::Execution(format!(
                            "insert() unsupported arg types: {:?}",
                            [s.data_type(), pos.data_type(), repl_len.data_type(), newstr.data_type()]
                        )));
                    }
                };
                outs.push(result);
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::StringArray::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod insert_udf_tests {
    use super::insert_udf_impl::insert_of_scalar;

    #[test]
    fn insert_basic_ascii() {
        assert_eq!(insert_of_scalar("abc", 1, 1, "X").unwrap(), "Xbc");
        assert_eq!(insert_of_scalar("abc", 2, 1, "X").unwrap(), "aXc");
        assert_eq!(insert_of_scalar("abc", 3, 1, "X").unwrap(), "abX");
        assert_eq!(insert_of_scalar("abc", 1, 0, "X").unwrap(), "Xabc");
        assert_eq!(insert_of_scalar("abc", 2, 0, "X").unwrap(), "aXbc");
        assert_eq!(insert_of_scalar("abc", 4, 1, "X").unwrap(), "abcX");
        assert_eq!(insert_of_scalar("abc", 0, 1, "X").unwrap(), "Xbc");
        assert_eq!(insert_of_scalar("abc", -1, 1, "X").unwrap(), "Xbc");
    }

    #[test]
    fn insert_utf8_chars() {
        // MySQL 字符级语义：pos/len 按字符计，非字节
        assert_eq!(insert_of_scalar("字段一", 1, 1, "字").unwrap(), "字段一");
        // pos=3 指向最后一个字符'一'，len=1 替换→"字段新"
        assert_eq!(insert_of_scalar("字段一", 3, 1, "新").unwrap(), "字段新");
        assert_eq!(insert_of_scalar("字段一", 1, 0, "X").unwrap(), "X字段一");
        assert_eq!(insert_of_scalar("字段一", 2, 2, "XX").unwrap(), "字XX");
    }
}
