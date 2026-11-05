//! PG 兼容 `LIKE` / `ILIKE ... ESCAPE <ch>` —— DataFusion 内建 LIKE 仅支持反斜杠转义，
//! PG 支持任意转义符（如 `ESCAPE '#'`）。本模块提供 `pks_like` / `pks_ilike` 标量 UDF
//! （返回 bool），由改写层 `rewrite_like_escape` 把 `X [I]LIKE Y ESCAPE 'z'` 改写到本 UDF。
//!
//! 实现策略：把 PG LIKE 模式翻译为锚定全匹配正则（`%`→`.*`、`_`→`.`、转义符后的字符按字面量），
//! 经 fancy-regex（已为项目依赖）求值。生成的正则不含反向引用，无引擎语义差。

use fancy_regex::Regex as FancyRegex;

/// 转义单个正则元字符。
fn regex_escape(c: char) -> String {
    match c {
        '.' | '^' | '$' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '\\' => {
            let mut s = String::with_capacity(2);
            s.push('\\');
            s.push(c);
            s
        }
        _ => c.to_string(),
    }
}

/// 把 PG LIKE 模式翻译为锚定全匹配正则。
/// `escape` 为 None 时退化为标准 LIKE（`%`/`_` 通配，`\` 字面量）；
/// 否则 `escape` 后的字符（含 `%`/`_`/`escape` 自身）按字面量处理。
fn like_pattern_to_regex(pattern: &str, escape: Option<char>) -> String {
    let mut re = String::with_capacity(pattern.len() + 2);
    re.push('^');
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(esc) = escape {
            if c == esc {
                // 转义符后的字符按字面量（含 % / _ / 转义符自身）
                if let Some(&nxt) = chars.peek() {
                    chars.next();
                    re.push_str(&regex_escape(nxt));
                    continue;
                }
                // 行尾孤立转义符：作为字面量转义符本身
                re.push_str(&regex_escape(c));
                continue;
            }
        }
        match c {
            '%' => re.push_str(".*"),
            '_' => re.push('.'),
            other => re.push_str(&regex_escape(other)),
        }
    }
    re.push('$');
    re
}

/// 求值 PG LIKE / ILIKE。`case_insensitive` 为 true 时对应 ILIKE。
/// 返回 `None` = 任一输入为 NULL（SQL NULL 语义）。
pub fn pks_like_eval(
    text: &str,
    pattern: &str,
    escape: Option<char>,
    case_insensitive: bool,
) -> Option<bool> {
    // (?s)：让 . 匹配换行（PG LIKE 视换行为普通字符，_ / % 跨换行匹配）。
    let mut re = String::from("(?s)");
    if case_insensitive {
        re.push_str("(?i)");
    }
    re.push_str(&like_pattern_to_regex(pattern, escape));
    let re = match FancyRegex::new(&re) {
        Ok(r) => r,
        // 非法模式保守返回 false（正常 PG 模式均可编译）
        Err(_) => return Some(false),
    };
    match re.is_match(text) {
        Ok(b) => Some(b),
        Err(_) => Some(false),
    }
}

#[cfg(feature = "datafusion-integration")]
pub mod udf {
    use super::pks_like_eval;
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result as DfResult, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };

    /// `pks_like(text, pattern, escape)` → Boolean（PG LIKE ... ESCAPE）。
    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    pub struct PksLikeUdf {
        sig: Signature,
    }

    impl PksLikeUdf {
        pub fn new() -> Self {
            Self {
                sig: Signature::any(3, Volatility::Immutable),
            }
        }
    }

    impl ScalarUDFImpl for PksLikeUdf {
        fn name(&self) -> &str {
            "pks_like"
        }
        fn signature(&self) -> &Signature {
            &self.sig
        }
        fn return_type(&self, _t: &[DataType]) -> DfResult<DataType> {
            Ok(DataType::Boolean)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> DfResult<ColumnarValue> {
            let vals: Vec<ScalarValue> = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => Ok(s.clone()),
                    ColumnarValue::Array(arr) if arr.len() == 1 => {
                        datafusion::scalar::ScalarValue::try_from_array(arr, 0)
                    }
                    ColumnarValue::Array(_) => Err(DataFusionError::NotImplemented(
                        "pks_like on array column not supported".to_string(),
                    )),
                })
                .collect::<Result<_, _>>()?;
            if vals.len() != 3 {
                return Err(DataFusionError::Execution(format!(
                    "pks_like() takes 3 arguments, got {}",
                    vals.len()
                )));
            }
            let get = |i: usize| -> Option<String> {
                match vals.get(i) {
                    Some(ScalarValue::Utf8(s)) => s.clone(),
                    _ => None,
                }
            };
            let (text, pattern, escape) = (get(0), get(1), get(2));
            match (text, pattern, escape) {
                (Some(t), Some(p), Some(e)) => {
                    // PG 转义符为单字符，取转义串首字符
                    let esc = e.chars().next();
                    let r = pks_like_eval(&t, &p, esc, false);
                    Ok(ColumnarValue::Scalar(ScalarValue::Boolean(r)))
                }
                _ => Ok(ColumnarValue::Scalar(ScalarValue::Boolean(None))),
            }
        }
    }

    pub fn pks_like_udf() -> datafusion::logical_expr::ScalarUDF {
        datafusion::logical_expr::ScalarUDF::new_from_impl(PksLikeUdf::new())
    }

    /// `pks_ilike(text, pattern, escape)` → Boolean（PG ILIKE ... ESCAPE，大小写不敏感）。
    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    pub struct PksIlikeUdf {
        sig: Signature,
    }

    impl PksIlikeUdf {
        pub fn new() -> Self {
            Self {
                sig: Signature::any(3, Volatility::Immutable),
            }
        }
    }

    impl ScalarUDFImpl for PksIlikeUdf {
        fn name(&self) -> &str {
            "pks_ilike"
        }
        fn signature(&self) -> &Signature {
            &self.sig
        }
        fn return_type(&self, _t: &[DataType]) -> DfResult<DataType> {
            Ok(DataType::Boolean)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> DfResult<ColumnarValue> {
            let vals: Vec<ScalarValue> = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => Ok(s.clone()),
                    ColumnarValue::Array(arr) if arr.len() == 1 => {
                        datafusion::scalar::ScalarValue::try_from_array(arr, 0)
                    }
                    ColumnarValue::Array(_) => Err(DataFusionError::NotImplemented(
                        "pks_ilike on array column not supported".to_string(),
                    )),
                })
                .collect::<Result<_, _>>()?;
            if vals.len() != 3 {
                return Err(DataFusionError::Execution(format!(
                    "pks_ilike() takes 3 arguments, got {}",
                    vals.len()
                )));
            }
            let get = |i: usize| -> Option<String> {
                match vals.get(i) {
                    Some(ScalarValue::Utf8(s)) => s.clone(),
                    _ => None,
                }
            };
            let (text, pattern, escape) = (get(0), get(1), get(2));
            match (text, pattern, escape) {
                (Some(t), Some(p), Some(e)) => {
                    let esc = e.chars().next();
                    let r = pks_like_eval(&t, &p, esc, true);
                    Ok(ColumnarValue::Scalar(ScalarValue::Boolean(r)))
                }
                _ => Ok(ColumnarValue::Scalar(ScalarValue::Boolean(None))),
            }
        }
    }

    pub fn pks_ilike_udf() -> datafusion::logical_expr::ScalarUDF {
        datafusion::logical_expr::ScalarUDF::new_from_impl(PksIlikeUdf::new())
    }
}

#[cfg(feature = "datafusion-integration")]
pub use udf::{pks_ilike_udf, pks_like_udf};

#[cfg(test)]
mod tests {
    use super::pks_like_eval;

    #[test]
    fn like_basic() {
        // % 匹配任意串、_ 匹配单字符
        assert_eq!(pks_like_eval("hawkeye", "h%", None, false), Some(true));
        assert_eq!(pks_like_eval("hawkeye", "h_", None, false), Some(false));
        assert_eq!(pks_like_eval("ha", "h_", None, false), Some(true));
        assert_eq!(pks_like_eval("abc", "a%c", None, false), Some(true));
        assert_eq!(pks_like_eval("abc", "a_c", None, false), Some(true));
    }

    #[test]
    fn like_escape_non_backslash() {
        // ESCAPE '#'：#% 表示字面 %
        assert_eq!(pks_like_eval("h%", "h#%", Some('#'), false), Some(true));
        assert_eq!(pks_like_eval("hawk", "h#%", Some('#'), false), Some(false));
        // ESCAPE '$'：_ 仍通配，但 $ 转义
        assert_eq!(pks_like_eval("i_dio", "i$_d_o", Some('$'), false), Some(true));
        assert_eq!(pks_like_eval("ma%a", "m%a%%a", Some('%'), false), Some(true));
    }

    #[test]
    fn ilike_case_insensitive() {
        assert_eq!(pks_like_eval("Hawkeye", "h%", None, true), Some(true));
        assert_eq!(pks_like_eval("Hawkeye", "h%", None, false), Some(false));
    }

    #[test]
    fn like_literal_underscore_via_escape() {
        // ESCAPE '\'：\_ 表示字面下划线
        assert_eq!(pks_like_eval("a_c", "a\\_c", Some('\\'), false), Some(true));
        assert_eq!(pks_like_eval("abc", "a\\_c", Some('\\'), false), Some(false));
    }
}
