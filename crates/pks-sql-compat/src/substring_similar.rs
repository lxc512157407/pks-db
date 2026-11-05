//! 批次三：PG `SUBSTRING ... SIMILAR ... ESCAPE` / `SUBSTRING ... FROM ... FOR ...`
//! （SIMILAR 子串提取）、`SUBSTRING(... FROM <regex>)`（POSIX 正则子串）、
//! 与 `x SIMILAR TO y [ESCAPE z]` 运算符的引擎实现。
//!
//! 算法对齐 PostgreSQL `similar_escape`：
//! - `escape_char + '"'` 为捕获定界切换（SIMILAR 子串的 `"..."` 提取语义）；
//! - `'%'`→`.*`、`'_'`→`.`；`^ $ .` 转义为字面；`()|*+?{}[]` 透传为 regex 元字符；
//! - SIMILAR 形态整串锚定（`^...$`）匹配；无捕获定界时返回整串匹配；
//! - `SIMILAR TO` 无 `ESCAPE` 时默认转义符为 `\`（PG 行为），`ESCAPE NULL`/`ESCAPE ''` 视为无转义。
//! - POSIX 字符类 `[[:alpha:]]` 等映射到 ASCII 等价（Rust `regex` crate 不支持 `[:...:]`）。

use regex::Regex;

/// 把 SQL POSIX 字符类映射到 Rust `regex` 可编译的 ASCII 等价。
fn map_posix_classes(s: &str) -> String {
    s.replace("[:alnum:]", "A-Za-z0-9")
        .replace("[:alpha:]", "A-Za-z")
        .replace("[:digit:]", "0-9")
        .replace("[:upper:]", "A-Z")
        .replace("[:lower:]", "a-z")
        .replace("[:space:]", " \t\n\r\u{0b}\u{0c}")
        .replace("[:word:]", "A-Za-z0-9_")
}

/// 把 SIMILAR 模式转为 Rust `regex`（锚定 `^...$`）。
///
/// 语义对齐 PostgreSQL `similar_escape`：
/// - `for_substring=true`：`escape_char + '"'` 切换**捕获定界**。捕获段包成 `(...)`（组 1），
///   非捕获段包成 `(?:...)`。PG 取**捕获组的最长匹配**——故捕获段内的量词贪心、
///   非捕获段的量词惰性（`*?`/`+?`/`??`/`.*?`），以让捕获组尽量长。
///   - 无捕获定界 → 整串作为捕获组 1。
///   - 末尾单个未闭合捕获（引号数为 1）→ 延到末尾，不报错；引号数 >1 且仍开启
///     → 视为畸形（对应语料 `statement error`）。
/// - `for_substring=false`：`SIMILAR TO` 整串匹配，`is_match` 即结果（无捕获）。
///
/// 返回 `(regex, for_substring)`。错误（非法转义）以 `Err` 返回——调用方据上下文转成
/// NULL 或运行时报错。
pub fn build_similar_regex(
    pattern: &str,
    esc: Option<char>,
    for_substring: bool,
) -> Result<(Regex, bool), String> {
    let mut segs: Vec<(bool, String)> = Vec::new(); // (is_capture, text)
    let mut cur_capture = false;
    let mut cur = String::new();
    let mut in_quote = false;
    let mut saw_quote = false;
    let mut toggles = 0usize;

    let flush = |segs: &mut Vec<(bool, String)>, cur_capture: bool, cur: &mut String| {
        if !cur.is_empty() {
            segs.push((cur_capture, std::mem::take(cur)));
        }
    };

    let chars: Vec<(usize, char)> = pattern.char_indices().collect();
    let n = chars.len();
    let mut i = 0;
    while i < n {
        let c = chars[i].1;
        if let Some(e) = esc {
            if c == e {
                if i + 1 >= n {
                    return Err("invalid escape string".to_string());
                }
                let next = chars[i + 1].1;
                i += 2;
                if for_substring && next == '"' {
                    flush(&mut segs, cur_capture, &mut cur);
                    cur_capture = !cur_capture;
                    in_quote = cur_capture;
                    saw_quote = true;
                    toggles += 1;
                    continue;
                }
                cur.push_str(&regex::escape(&next.to_string()));
                continue;
            }
        }
        match c {
            '"' if for_substring => cur.push('"'), // 未转义的 " 在 SIMILAR 正则里是字面量
            '%' => cur.push_str(if cur_capture { ".*" } else { ".*?" }),
            '_' => cur.push('.'),
            '^' => cur.push_str("\\^"),
            '$' => cur.push_str("\\$"),
            '.' => cur.push_str("\\."),
            '\\' => cur.push_str("\\\\"),
            '(' | ')' | '|' => cur.push(c),
            '*' => cur.push_str(if cur_capture { "*" } else { "*?" }),
            '+' => cur.push_str(if cur_capture { "+" } else { "+?" }),
            '?' => cur.push_str(if cur_capture { "?" } else { "??" }),
            '{' => cur.push_str(if cur_capture { "{" } else { "{?" }),
            '}' | '[' | ']' => cur.push(c),
            other => cur.push_str(&regex::escape(&other.to_string())),
        }
        i += 1;
    }
    if in_quote {
        if toggles == 1 {
            // 末尾单个未闭合捕获：延到末尾，不报错
            flush(&mut segs, cur_capture, &mut cur);
        } else {
            return Err("unterminated substring pattern".to_string());
        }
    } else {
        flush(&mut segs, cur_capture, &mut cur);
    }

    let mut body = String::new();
    for (cap, text) in &segs {
        if *cap {
            body.push('(');
            body.push_str(text);
            body.push(')');
        } else {
            body.push_str("(?:");
            body.push_str(text);
            body.push(')');
        }
    }
    // PG 子串提取语义分两种：
    // - 有显式捕获定界（escape+'"'，即 `saw_quote`）→ 整串锚定 `^...$`，捕获须落在
    //   锚定匹配内（无前导通配时捕获须从串首开始，如 strings.slt:317 返回 NULL）。
    // - 无显式捕获定界 → 整串作为捕获组 1，做“子串”匹配（不锚定），取最长匹配
    //   （如 create_view.slt:1065 `substring('foo' similar 'f')` ⇒ 'f'）。
    let no_capture_substring = for_substring && !saw_quote;
    if no_capture_substring {
        // 非捕获段在子串提取语境下须贪心以取最长（否则 `.*?` 会匹配空串），再整串包为组 1。
        body = format!(
            "({})",
            body.replace(".*?", ".*")
                .replace("*?", "*")
                .replace("+?", "+")
                .replace("??", "?")
                .replace("{?", "{")
        );
    }
    let body = map_posix_classes(&body);
    let full = if no_capture_substring {
        body // 子串匹配，不锚定整串
    } else {
        format!("^{body}$") // 显式捕获子串 / SIMILAR TO：整串锚定
    };
    let re = Regex::new(&full).map_err(|e| format!("invalid SIMILAR pattern: {e}"))?;
    Ok((re, for_substring))
}

/// `SUBSTRING(string SIMILAR pattern ESCAPE escape)` / `SUBSTRING(string FROM pattern FOR escape)`。
/// 任一输入为 NULL → NULL；`escape` 空串 → 无转义；`escape` 多字符 → 报错。
/// 捕获组未参与 / 无匹配 → NULL。
pub fn substring_similar_eval(
    s: Option<&str>,
    p: Option<&str>,
    e: Option<&str>,
) -> Result<Option<String>, String> {
    let (s, p, e) = match (s, p, e) {
        (Some(a), Some(b), Some(c)) => (a, b, c),
        _ => return Ok(None),
    };
    if e.chars().count() > 1 {
        return Err(
            "SUBSTRING ... ESCAPE ... requires a single-character escape string".to_string(),
        );
    }
    let esc = if e.is_empty() { None } else { e.chars().next() };
    let (re, _) = build_similar_regex(p, esc, true)?;
    match re.captures(s) {
        Some(cap) => Ok(cap.get(1).map(|m| m.as_str().to_string())),
        None => Ok(None),
    }
}

/// `SUBSTRING(string FROM regex)`（POSIX 正则子串，不锚定）。
/// 含捕获组 1 且其参与匹配 → 返回组 1；含组但组未参与 → NULL；无组 → 整串匹配；
/// 无匹配 → NULL。
pub fn substring_regex_eval(s: Option<&str>, p: Option<&str>) -> Result<Option<String>, String> {
    let (s, p) = match (s, p) {
        (Some(a), Some(b)) => (a, b),
        _ => return Ok(None),
    };
    let re = Regex::new(p).map_err(|e| format!("invalid regex: {e}"))?;
    match re.captures(s) {
        Some(cap) => {
            if re.captures_len() > 1 {
                Ok(cap.get(1).map(|m| m.as_str().to_string()))
            } else {
                Ok(cap.get(0).map(|m| m.as_str().to_string()))
            }
        }
        None => Ok(None),
    }
}

/// `string SIMILAR TO pattern [ESCAPE escape]`。
/// `escape=NULL` → 默认转义符 `\`；`escape=""` → 无转义；多字符 → 报错。
pub fn similar_to_eval(
    s: Option<&str>,
    p: Option<&str>,
    e: Option<&str>,
) -> Result<Option<bool>, String> {
    let (s, p) = match (s, p) {
        (Some(a), Some(b)) => (a, b),
        _ => return Ok(None),
    };
    let esc = match e {
        None => Some('\\'),
        Some("") => None,
        Some(x) => {
            if x.chars().count() > 1 {
                return Err("ESCAPE string must be exactly one character".to_string());
            }
            x.chars().next()
        }
    };
    let (re, _) = build_similar_regex(p, esc, false)?;
    Ok(Some(re.is_match(s)))
}

#[cfg(feature = "datafusion-integration")]
mod udf {
    use super::{similar_to_eval, substring_regex_eval, substring_similar_eval};
    use datafusion::arrow::array::{ArrayRef, BooleanArray, StringArray};
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result as DfResult, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    /// 把第 r 行（标量已按 n 广播为数组）取出 Utf8 值。
    fn str_at(arr: &ArrayRef, r: usize) -> DfResult<Option<String>> {
        let sv = ScalarValue::try_from_array(arr, r)?;
        match sv {
            ScalarValue::Utf8(s) => Ok(s),
            _ => Ok(None),
        }
    }

    /// 通用：把若干字符串列按行取出，逐行调用 `f(r)`，收集为 `StringArray`。
    fn run_string_udf<F>(n_out: usize, f: F) -> DfResult<ColumnarValue>
    where
        F: Fn(usize) -> DfResult<Option<String>>,
    {
        let mut out: Vec<Option<String>> = Vec::with_capacity(n_out);
        for r in 0..n_out {
            out.push(f(r)?);
        }
        Ok(ColumnarValue::Array(Arc::new(StringArray::from(out))))
    }

    /// 通用：逐行调用 `f(r)`，收集为 `BooleanArray`。
    fn run_bool_udf<F>(n_out: usize, f: F) -> DfResult<ColumnarValue>
    where
        F: Fn(usize) -> DfResult<Option<bool>>,
    {
        let mut out: Vec<Option<bool>> = Vec::with_capacity(n_out);
        for r in 0..n_out {
            out.push(f(r)?);
        }
        Ok(ColumnarValue::Array(Arc::new(BooleanArray::from(out))))
    }

    fn coerce_utf8(arg_types: &[DataType]) -> DfResult<Vec<DataType>> {
        Ok(vec![DataType::Utf8; arg_types.len()])
    }

    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    pub struct PksSubstringSimilarUdf {
        sig: Signature,
    }
    impl PksSubstringSimilarUdf {
        pub fn new() -> Self {
            Self {
                sig: Signature::uniform(3, vec![DataType::Utf8], Volatility::Immutable),
            }
        }
    }
    impl ScalarUDFImpl for PksSubstringSimilarUdf {
        fn name(&self) -> &str {
            "pks_substring_similar"
        }
        fn signature(&self) -> &Signature {
            &self.sig
        }
        fn return_type(&self, _t: &[DataType]) -> DfResult<DataType> {
            Ok(DataType::Utf8)
        }
        fn coerce_types(&self, arg_types: &[DataType]) -> DfResult<Vec<DataType>> {
            coerce_utf8(arg_types)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> DfResult<ColumnarValue> {
            let n = args.number_rows.max(1);
            let a0 = args.args[0].clone().into_array(n)?;
            let a1 = args.args[1].clone().into_array(n)?;
            let a2 = args.args[2].clone().into_array(n)?;
            run_string_udf(n, |r| {
                substring_similar_eval(str_at(&a0, r)?.as_deref(), str_at(&a1, r)?.as_deref(), str_at(&a2, r)?.as_deref())
                    .map_err(DataFusionError::Execution)
            })
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    pub struct PksSubstringRegexUdf {
        sig: Signature,
    }
    impl PksSubstringRegexUdf {
        pub fn new() -> Self {
            Self {
                sig: Signature::uniform(2, vec![DataType::Utf8], Volatility::Immutable),
            }
        }
    }
    impl ScalarUDFImpl for PksSubstringRegexUdf {
        fn name(&self) -> &str {
            "pks_substring_regex"
        }
        fn signature(&self) -> &Signature {
            &self.sig
        }
        fn return_type(&self, _t: &[DataType]) -> DfResult<DataType> {
            Ok(DataType::Utf8)
        }
        fn coerce_types(&self, arg_types: &[DataType]) -> DfResult<Vec<DataType>> {
            coerce_utf8(arg_types)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> DfResult<ColumnarValue> {
            let n = args.number_rows.max(1);
            let a0 = args.args[0].clone().into_array(n)?;
            let a1 = args.args[1].clone().into_array(n)?;
            run_string_udf(n, |r| {
                substring_regex_eval(str_at(&a0, r)?.as_deref(), str_at(&a1, r)?.as_deref())
                    .map_err(DataFusionError::Execution)
            })
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    pub struct PksSimilarToUdf {
        sig: Signature,
    }
    impl PksSimilarToUdf {
        pub fn new() -> Self {
            Self {
                sig: Signature::uniform(3, vec![DataType::Utf8], Volatility::Immutable),
            }
        }
    }
    impl ScalarUDFImpl for PksSimilarToUdf {
        fn name(&self) -> &str {
            "pks_similar_to"
        }
        fn signature(&self) -> &Signature {
            &self.sig
        }
        fn return_type(&self, _t: &[DataType]) -> DfResult<DataType> {
            Ok(DataType::Boolean)
        }
        fn coerce_types(&self, arg_types: &[DataType]) -> DfResult<Vec<DataType>> {
            coerce_utf8(arg_types)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> DfResult<ColumnarValue> {
            let n = args.number_rows.max(1);
            let a0 = args.args[0].clone().into_array(n)?;
            let a1 = args.args[1].clone().into_array(n)?;
            let a2 = args.args[2].clone().into_array(n)?;
            run_bool_udf(n, |r| {
                similar_to_eval(str_at(&a0, r)?.as_deref(), str_at(&a1, r)?.as_deref(), str_at(&a2, r)?.as_deref())
                    .map_err(DataFusionError::Execution)
            })
        }
    }

    pub fn pks_substring_similar_udf() -> ScalarUDF {
        ScalarUDF::new_from_impl(PksSubstringSimilarUdf::new())
    }
    pub fn pks_substring_regex_udf() -> ScalarUDF {
        ScalarUDF::new_from_impl(PksSubstringRegexUdf::new())
    }
    pub fn pks_similar_to_udf() -> ScalarUDF {
        ScalarUDF::new_from_impl(PksSimilarToUdf::new())
    }
}

#[cfg(feature = "datafusion-integration")]
pub use udf::{
    pks_similar_to_udf, pks_substring_regex_udf, pks_substring_similar_udf,
};

#[cfg(test)]
mod tests {
    use super::*;

    // ---- SUBSTRING SIMILAR（语料硬锚点 strings.slt:307-372）----
    #[test]
    fn sim_bcd() {
        assert_eq!(
            substring_similar_eval(Some("abcdefg"), Some("a#\"(b_d)#\"%"), Some("#")),
            Ok(Some("bcd".to_string()))
        );
    }
    #[test]
    fn sim_null_no_quote() {
        // strings.slt:317 — 无未转义捕获 → 无匹配 → NULL
        assert_eq!(
            substring_similar_eval(Some("abcdefg"), Some("#\"(b_d)#\"%"), Some("#")),
            Ok(None)
        );
    }
    #[test]
    fn sim_bcdef() {
        assert_eq!(
            substring_similar_eval(Some("abcdefg"), Some("a#\"%#\"g"), Some("#")),
            Ok(Some("bcdef".to_string()))
        );
    }
    #[test]
    fn sim_abcdefg_star() {
        assert_eq!(
            substring_similar_eval(Some("abcdefg"), Some("a*#\"%#\"g*"), Some("#")),
            Ok(Some("abcdefg".to_string()))
        );
    }
    #[test]
    fn sim_alt_left() {
        assert_eq!(
            substring_similar_eval(Some("abcdefg"), Some("a|b#\"%#\"g"), Some("#")),
            Ok(Some("bcdef".to_string()))
        );
    }
    #[test]
    fn sim_alt_right() {
        assert_eq!(
            substring_similar_eval(Some("abcdefg"), Some("a#\"%#\"x|g"), Some("#")),
            Ok(Some("bcdef".to_string()))
        );
    }
    #[test]
    fn sim_alt_inner() {
        assert_eq!(
            substring_similar_eval(Some("abcdefg"), Some("a#\"%|ab#\"g"), Some("#")),
            Ok(Some("bcdef".to_string()))
        );
    }
    #[test]
    fn sim_unterminated_open() {
        // strings.slt:365 — 捕获未闭合 → 整串
        assert_eq!(
            substring_similar_eval(Some("abcdefg"), Some("a#\"%g"), Some("#")),
            Ok(Some("bcdefg".to_string()))
        );
    }
    #[test]
    fn sim_whole() {
        // strings.slt:370 — 无捕获定界 → 整串
        assert_eq!(
            substring_similar_eval(Some("abcdefg"), Some("a%g"), Some("#")),
            Ok(Some("abcdefg".to_string()))
        );
    }
    #[test]
    fn sim_escape_null_is_null() {
        // strings.slt:322 — ESCAPE NULL → NULL
        assert_eq!(
            substring_similar_eval(Some("abcdefg"), Some("%"), None),
            Ok(None)
        );
    }
    #[test]
    fn sim_create_view_1065() {
        // create_view.slt:1065 — 无捕获定界，小写 similar/escape，返回最左匹配 'f'
        assert_eq!(
            substring_similar_eval(Some("foo"), Some("f"), Some("#")),
            Ok(Some("f".to_string()))
        );
    }
    #[test]
    fn sim_bare_percent_longest() {
        // 无捕获定界 + 裸 `%` → 整串最长匹配（贪心），PG 返回整串
        assert_eq!(
            substring_similar_eval(Some("abc"), Some("%"), Some("#")),
            Ok(Some("abc".to_string()))
        );
    }
    #[test]
    fn sim_string_null_is_null() {
        assert_eq!(
            substring_similar_eval(None, Some("%"), Some("#")),
            Ok(None)
        );
    }
    #[test]
    fn sim_pattern_null_is_null() {
        assert_eq!(
            substring_similar_eval(Some("abcdefg"), None, Some("#")),
            Ok(None)
        );
    }
    #[test]
    fn sim_unbalanced_error() {
        // strings.slt:362 — statement error（未闭合捕获）
        assert!(substring_similar_eval(Some("abcdefg"), Some("a*#\"%#\"g*#\"x"), Some("#")).is_err());
    }

    // ---- SUBSTRING FROM regex（strings.slt:374-388）----
    #[test]
    fn rx_cde_dot() {
        assert_eq!(
            substring_regex_eval(Some("abcdefg"), Some("c.e")),
            Ok(Some("cde".to_string()))
        );
    }
    #[test]
    fn rx_cde_group() {
        assert_eq!(
            substring_regex_eval(Some("abcdefg"), Some("b(.*)f")),
            Ok(Some("cde".to_string()))
        );
    }
    #[test]
    fn rx_no_group_null() {
        // strings.slt:385 — 捕获组未参与 → NULL
        assert_eq!(
            substring_regex_eval(Some("foo"), Some("foo(bar)?")),
            Ok(None)
        );
    }

    // ---- SIMILAR TO（strings.slt:390-423）----
    #[test]
    fn st_true() {
        assert_eq!(
            similar_to_eval(Some("abcdefg"), Some("_bcd%"), None),
            Ok(Some(true))
        );
    }
    #[test]
    fn st_false() {
        assert_eq!(
            similar_to_eval(Some("abcdefg"), Some("bcd%"), None),
            Ok(Some(false))
        );
    }
    #[test]
    fn st_escape_hash_false() {
        assert_eq!(
            similar_to_eval(Some("abcdefg"), Some("_bcd#%"), Some("#")),
            Ok(Some(false))
        );
    }
    #[test]
    fn st_escape_hash_true() {
        assert_eq!(
            similar_to_eval(Some("abcd%"), Some("_bcd#%"), Some("#")),
            Ok(Some(true))
        );
    }
    #[test]
    fn st_default_escape_false() {
        // strings.slt:410 — 默认转义符 '\'：\% 为字面 %
        assert_eq!(
            similar_to_eval(Some("abcdefg"), Some("_bcd\\%"), None),
            Ok(Some(false))
        );
    }
    #[test]
    fn st_empty_escape_true() {
        // strings.slt:415 — ESCAPE '' 无转义：\% 即 \ + 任意
        assert_eq!(
            similar_to_eval(Some("abcd\\efg"), Some("_bcd\\%"), Some("")),
            Ok(Some(true))
        );
    }
    #[test]
    fn st_posix_class() {
        // 兼容性：[:alpha:] 映射
        assert_eq!(
            similar_to_eval(Some("abc"), Some("[[:alpha:]]+"), None),
            Ok(Some(true))
        );
    }
    #[test]
    fn st_null_input() {
        assert_eq!(similar_to_eval(None, Some("_bcd%"), None), Ok(None));
    }
}
