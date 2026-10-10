//! locate UDF（自 math_functions.rs 1:1 下沉）。

/// MySQL `locate(substr, str)`：返回 substr 在 str 中首次出现的 1-based 位置。
/// - 找不到返回 0；空子串返回 1（MySQL 口径）
/// - 参数顺序与标准 SQL `strpos(str, substr)` 相反
/// - UTF-8 字符级语义
#[cfg(feature = "datafusion-integration")]
pub fn locate_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(locate_udf_impl::LocateUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod locate_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct LocateUdf {
        signature: Signature,
    }

    impl LocateUdf {
        pub fn new() -> Self {
            LocateUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for LocateUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    /// MySQL `locate(substr, str)` 单行求值（UTF-8 字符级）
    /// 也支持可选第三参数 pos：从 pos（1-based）开始搜索
    pub(super) fn locate_of_scalar(substr: &str, s: &str, start_pos: Option<i64>) -> Option<i64> {
        let start_pos = start_pos.filter(|p| *p > 0).unwrap_or(1) as usize;
        if substr.is_empty() {
            return Some(1);
        }
        if s.is_empty() {
            return Some(0);
        }
        let char_indices: Vec<(usize, char)> = s.char_indices().collect();
        if char_indices.is_empty() {
            return Some(0);
        }
        let start_idx = char_indices.get(start_pos.saturating_sub(1)).map(|&(idx, _)| idx).unwrap_or(s.len());
        let remaining = &s[start_idx..];
        if remaining.starts_with(substr) {
            return Some(start_pos as i64);
        }
        let sub_chars: Vec<char> = substr.chars().collect();
        for (offset, (_, _)) in char_indices.iter().enumerate().skip(start_pos.saturating_sub(1)) {
            let pos = offset + 1;
            if s[char_indices[offset].0..].starts_with(substr) {
                return Some(pos as i64);
            }
        }
        Some(0)
    }

    /// Binary 版本：按字节搜索（MySQL _ujis / binary literal 口径）
    pub(super) fn locate_of_bytes(substr: &[u8], s: &[u8]) -> Option<i64> {
        if substr.is_empty() {
            return Some(1);
        }
        if s.is_empty() {
            return Some(0);
        }
        for (pos, i) in s.iter().enumerate() {
            if s[pos..].starts_with(substr) {
                return Some((pos + 1) as i64);
            }
        }
        Some(0)
    }

    impl ScalarUDFImpl for LocateUdf {
        fn name(&self) -> &str {
            "locate"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Int64)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            if args.args.len() != 2 && args.args.len() != 3 {
                return Err(DataFusionError::Execution(format!(
                    "locate() requires 2 or 3 arguments, got {}",
                    args.args.len()
                )));
            }

            // 行数口径（与 if.rs 同款，2026-10-07 先例）：数组侧真实最大长度；
            // 有数组参数但全为空数组 → 0 行；全标量 → 广播 1 行。不能对
            // "Scalar=1 与数组行长"取 max：标量字面量 × 0 行数组混参时
            // （如 locate('@', email) 且 email 空集）max=1 会按 1 行展开，
            // 数组侧 rows[i][0] 越界 panic（mysql-mtr insert.slt 实锤，
            // 2026-10-10）；也不能取 min（标量×多行数组会被错误截成 1 行）。
            let array_max = args
                .args
                .iter()
                .filter_map(|a| match a {
                    ColumnarValue::Array(arr) => Some(arr.len()),
                    ColumnarValue::Scalar(_) => None,
                })
                .max()
                .unwrap_or(0);
            let len = if array_max == 0 {
                if args.args.iter().any(|a| matches!(a, ColumnarValue::Array(_))) {
                    0
                } else {
                    1
                }
            } else {
                array_max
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

            let mut outs: Vec<Option<i64>> = Vec::with_capacity(len);
            for i in 0..len {
                let substr = &rows[0][i];
                let s = &rows[1][i];
                let start_pos = if args.args.len() == 3 {
                    match &rows[2][i] {
                        ScalarValue::Int64(Some(p)) => Some(*p),
                        ScalarValue::Int32(Some(p)) => Some(i64::from(*p)),
                        _ => None,
                    }
                } else {
                    None
                };

                let val: Option<i64> = match (substr, s) {
                    (ScalarValue::Utf8(Some(substr)), ScalarValue::Utf8(Some(s))) => {
                        locate_of_scalar(substr, s, start_pos)
                    }
                    (ScalarValue::LargeUtf8(Some(substr)), ScalarValue::LargeUtf8(Some(s))) => {
                        locate_of_scalar(substr, s, start_pos)
                    }
                    (ScalarValue::Binary(Some(substr)), ScalarValue::Binary(Some(s))) => {
                        locate_of_bytes(substr, s)
                    }
                    (ScalarValue::Utf8(Some(substr)), ScalarValue::Binary(Some(s))) => {
                        let sub_bytes = substr.as_bytes();
                        locate_of_bytes(sub_bytes, s)
                    }
                    (ScalarValue::Binary(Some(substr)), ScalarValue::Utf8(Some(s))) => {
                        let s_bytes = s.as_bytes();
                        locate_of_bytes(substr, s_bytes)
                    }
                    _ if substr.is_null() || s.is_null() => {
                        outs.push(None);
                        continue;
                    }
                    _ => {
                        return Err(DataFusionError::Execution(format!(
                            "locate() unsupported arg types: {:?}",
                            [substr.data_type(), s.data_type()]
                        )));
                    }
                };
                outs.push(val);
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::Int64Array::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod locate_udf_tests {
    use super::locate_udf_impl::{locate_of_scalar, locate_of_bytes};

    #[test]
    fn locate_scalar_x_empty_array_no_panic() {
        // mysql-mtr insert.slt 实锤的 panic 形态（2026-10-10）：
        // locate('@', email) 首参字面量、次参 0 行数组——旧 len 口径
        // max(Scalar=1, Array=0)=1 按一行展开 → rows[1][0] 越界 panic。
        // 修后口径：有数组参数且全空 → 0 行结果。
        use super::locate_udf_impl::LocateUdf;
        use datafusion::arrow::array::{Array, ArrayRef, StringArray};
        use datafusion::arrow::datatypes::{DataType, Field};
        use datafusion::common::ScalarValue;
        use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl};
        use std::sync::Arc;
        let udf = LocateUdf::new();
        let empty_utf8: ArrayRef = Arc::new(StringArray::from(Vec::<Option<String>>::new()));
        let out = udf
            .invoke_with_args(ScalarFunctionArgs {
                args: vec![
                    ColumnarValue::Scalar(ScalarValue::Utf8(Some("@".to_string()))),
                    ColumnarValue::Array(empty_utf8),
                ],
                arg_fields: vec![
                    Arc::new(Field::new("substr", DataType::Utf8, true)),
                    Arc::new(Field::new("s", DataType::Utf8, true)),
                ],
                number_rows: 0,
                return_field: Arc::new(Field::new("o", DataType::Int64, true)),
                config_options: Arc::new(datafusion::config::ConfigOptions::default()),
            })
            .expect("标量×空数组混参不得 panic");
        match out {
            ColumnarValue::Array(a) => assert_eq!(a.len(), 0, "空数组入参必须产长度 0 数组"),
            ColumnarValue::Scalar(_) => panic!("空数组入参不得产出标量"),
        }
        // 全标量（无数组参数）仍应正常产 1 行结果（广播语义不回归）
        let out2 = udf
            .invoke_with_args(ScalarFunctionArgs {
                args: vec![
                    ColumnarValue::Scalar(ScalarValue::Utf8(Some("bc".to_string()))),
                    ColumnarValue::Scalar(ScalarValue::Utf8(Some("abcd".to_string()))),
                ],
                arg_fields: vec![
                    Arc::new(Field::new("substr", DataType::Utf8, true)),
                    Arc::new(Field::new("s", DataType::Utf8, true)),
                ],
                number_rows: 1,
                return_field: Arc::new(Field::new("o", DataType::Int64, true)),
                config_options: Arc::new(datafusion::config::ConfigOptions::default()),
            })
            .expect("全标量入参不得 panic");
        match out2 {
            ColumnarValue::Array(a) => assert_eq!(a.len(), 1),
            ColumnarValue::Scalar(_) => {}
        }
    }

    #[test]
    fn locate_basic_cases() {
        assert_eq!(locate_of_scalar("bc", "abc", None).unwrap(), 2);
        assert_eq!(locate_of_scalar("x", "abc", None).unwrap(), 0);
        assert_eq!(locate_of_scalar("", "abc", None).unwrap(), 1);
        assert_eq!(locate_of_scalar("ab", "", None).unwrap(), 0);
        assert_eq!(locate_of_scalar("abc", "abc", None).unwrap(), 1);
    }

    #[test]
    fn locate_utf8() {
        assert_eq!(locate_of_scalar("字段", "字段一字段二", None).unwrap(), 1);
        assert_eq!(locate_of_scalar("一", "字段一", None).unwrap(), 3);
        assert_eq!(locate_of_scalar("新", "字段一", None).unwrap(), 0);
    }

    #[test]
    fn locate_with_start_pos() {
        // start_pos=1 (default) → same as no third arg
        assert_eq!(locate_of_scalar("bc", "abc", Some(1)).unwrap(), 2);
        // start_pos=2 → start from 'b', still finds 'bc'
        assert_eq!(locate_of_scalar("bc", "abc", Some(2)).unwrap(), 2);
        // start_pos=3 → start from 'c', 'bc' not found after pos 3
        assert_eq!(locate_of_scalar("bc", "abc", Some(3)).unwrap(), 0);
        // start_pos beyond length → not found
        assert_eq!(locate_of_scalar("a", "abc", Some(10)).unwrap(), 0);
        // start_pos <= 0 treated as 1
        assert_eq!(locate_of_scalar("ab", "abc", Some(0)).unwrap(), 1);
    }

    #[test]
    fn locate_binary() {
        assert_eq!(locate_of_bytes(b"bc", b"abc").unwrap(), 2);
        assert_eq!(locate_of_bytes(b"x", b"abc").unwrap(), 0);
        assert_eq!(locate_of_bytes(b"", b"abc").unwrap(), 1);
        assert_eq!(locate_of_bytes(b"ab", b"").unwrap(), 0);
    }
}
