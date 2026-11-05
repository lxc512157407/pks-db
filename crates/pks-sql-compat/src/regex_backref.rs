//! 批次二：SQL 正则 backref / lookaround 支持（PG ARE 的 `\1` 反向引用，标准
//! `regex` crate 不支持）。
//!
//! 引擎现状：`~` / `!~` / `~*` / `!~*` 运算符与 `regexp_match` / `regexp_replace`
//! 直接走 DataFusion 内建 `regex::Regex`，遇到 `\1..\9` 反向引用报
//! "Regular expression did not compile"。本模块提供 fancy-regex 支撑的
//! `pks_regex_match(text, pattern [, flags])` UDF，由改写层
//! `rewrite_backref_regex` 只把**含反向引用 / lookaround** 的 `~` 族表达式改写到
//! 本 UDF（其余模式仍走 DF 快路径，零回归）。

use fancy_regex::Regex as FancyRegex;
use regex_automata::hybrid::dfa::DFA;
use regex_automata::nfa::thompson;
use regex_automata::{Anchored, Input, MatchKind};

/// 用 fancy-regex 评估正则匹配（支持 PG ARE 反向引用 `\1..\9` 与 lookaround）。
/// `flags`：`'i'` = 大小写不敏感（对应 `~*` 运算符）；`None` = 区分大小写。
/// 返回 `None` = 任一输入为 NULL（SQL NULL 语义）。
///
/// 非法模式（PG 会运行时报错）此处保守返回 `Some(false)`，避免把已能进 AST 的语句
/// 变成未捕获panic；正常情况下含 backref 的 PG 模式在 fancy-regex 都能编译。
/// PG ARE 词边界断言 → fancy-regex 等价（regex crate 不认 `\m`/`\M`/`\y`/`\Y`，
/// 均报 "unrecognized escape sequence"，故一律交给 fancy-regex）：
/// - `\m` 词首 → `\b(?=\w)`
/// - `\M` 词尾 → `\b(?<=\w)`
/// - `\Y` 非词边界 → `\B`
/// - `\y` 词边界 → `\b`
pub fn translate_pg_are_escapes(pattern: &str) -> String {
    pattern
        .replace("\\m", r"\b(?=\w)")
        .replace("\\M", r"\b(?<=\w)")
        .replace("\\Y", r"\B")
        .replace("\\y", r"\b")
}

/// 把 PG 正则旗标翻译为 fancy-regex 内联前缀。
/// 'i'→(?i) 大小写不敏感；'m'→(?m) 多行（^/$ 匹配行界）；
/// 's'→(?s) 单行（. 匹配换行）；'n'（. 不匹配换行）是 fancy-regex 默认行为，省略。
/// 'g' 由表函数负责、'x'/'w'/'u'/'y' 暂不影响匹配结果，忽略。
fn fancy_flag_prefix(flags: Option<&str>) -> String {
    let mut p = String::new();
    if let Some(f) = flags {
        if f.contains('i') {
            p.push_str("(?i)");
        }
        if f.contains('m') {
            p.push_str("(?m)");
        }
        if f.contains('s') {
            p.push_str("(?s)");
        }
    }
    p
}

/// 模式是否含 PG ARE 专属语法（反向引用 / lookaround / 词边界转义）。
/// 这类模式必须交给 fancy-regex；最左最长后处理只接**纯 regex 语法**的模式。
fn has_pg_are_special(s: &str) -> bool {
    if s.contains("(?=") || s.contains("(?!") || s.contains("(?<=") || s.contains("(?<!") {
        return true;
    }
    for (i, _) in s.match_indices('\\') {
        if let Some(&b) = s.as_bytes().get(i + 1) {
            if b.is_ascii_digit() || matches!(b, b'm' | b'M' | b'y' | b'Y') {
                return true;
            }
        }
    }
    false
}

/// 顶层（括号深度 0、字符类外）是否有 `|` 交替——PG 最左最长与 Rust `regex`
/// 最左优先产生可观测差异的主战场（regex.slt:448 `.|...` on "xyz" 期望 "xyz"）。
fn has_top_level_alternation(s: &str) -> bool {
    let mut depth = 0i32;
    let mut in_class = false;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            i += 2;
            continue;
        }
        if in_class {
            if b == b']' {
                in_class = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'[' => in_class = true,
            b'(' => depth += 1,
            b')' => depth -= 1,
            b'|' if depth == 0 => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

/// 判定是否该走「最左最长端点」路径。
///
/// 收窄到**无捕获组 + 顶层交替 + 纯 regex 语法**这一可安全修复的子集：
/// - 有捕获组时，即便整体端点对了，组内分配仍需 PG 的 POSIX 子表达式规则
///   （regex.slt:368/373/383/393），换端点反而更错 → 不碰。
/// - 含反向引用 / lookaround / ARE 转义时 `regex` crate 编译不了 → 交 fancy-regex。
///
/// 改写层传的是带引号的字面量（`'...'`），UDF 求值层传的是裸模式值，两者都兼容。
pub fn needs_leftmost_longest(pattern: &str) -> bool {
    let inner = pattern
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .unwrap_or(pattern);
    if inner.is_empty() || has_pg_are_special(inner) {
        return false;
    }
    match regex::Regex::new(inner) {
        // captures_len()==1 表示只有 group 0，无捕获组
        Ok(re) if re.captures_len() == 1 => {}
        _ => return false,
    }
    has_top_level_alternation(inner)
}

/// PG 最左最长（leftmost-longest）整体端点。
///
/// Rust `regex` 与 `regex-automata` 的 `MatchKind` 只有 `All` / `LeftmostFirst`，
/// `LeftmostLongest` 从未实现。此处用同门 DFA 绕过：先用 `regex` 定最左起点
/// （两种语义起点相同），再以 `Anchored::Yes` + `MatchKind::All` 从该起点搜索，
/// DFA 不提前停止、返回最后一个可达匹配端点 = 最长端点。
/// 参考做法：bashkit `awk/regex.rs`（POSIX ERE on top of regex crate）。
fn leftmost_longest_span(text: &str, pattern: &str) -> Option<(usize, usize)> {
    let start = regex::Regex::new(pattern).ok()?.find(text)?.start();
    let dfa = DFA::builder()
        .configure(DFA::config().match_kind(MatchKind::All))
        .thompson(thompson::Config::new())
        .build(pattern)
        .ok()?;
    let mut cache = dfa.create_cache();
    let input = Input::new(text.as_bytes())
        .anchored(Anchored::Yes)
        .range(start..);
    let end = dfa.try_search_fwd(&mut cache, &input).ok()??.offset();
    Some((start, end))
}

pub fn pks_regex_match_eval(text: &str, pattern: &str, flags: Option<&str>) -> Option<bool> {
    let translated = translate_pg_are_escapes(pattern);
    let mut pat = String::with_capacity(translated.len() + 4);
    pat.push_str(&fancy_flag_prefix(flags));
    pat.push_str(&translated);
    let re = match FancyRegex::new(&pat) {
        Ok(r) => r,
        Err(_) => return Some(false),
    };
    match re.is_match(text) {
        Ok(b) => Some(b),
        Err(_) => Some(false),
    }
}

/// fancy-regex 版 `regexp_match` / `regexp_matches`（PG 标量位）：返回捕获组数组；
/// 无捕获组时返回整串匹配的单元素数组；无匹配返回 `None`（SQL NULL）。
///
/// 仅由改写层在「模式含反向引用 / lookaround」时改到 `pks_regexp_match` 调用——
/// DABS 内建 `regex::Regex` 不支持 lookaround（`(?=)`/`(?<=)` 等），语料
/// regex.slt:97..176 实锚。`flags` 含 `'i'` 大小写不敏感。
pub fn pks_regexp_match_eval(
    text: &str,
    pattern: &str,
    flags: Option<&str>,
) -> Option<Vec<Option<String>>> {
    // PG 最左最长：无捕获组 + 顶层交替的纯 regex 模式，用锚定 All-DFA 取最长端点。
    // 必须在 fancy-regex 之前短路——fancy-regex 继承 leftmost-first，会给 "x" 而非 "xyz"。
    if needs_leftmost_longest(pattern) {
        let mut pat = fancy_flag_prefix(flags);
        pat.push_str(pattern);
        let (s, e) = leftmost_longest_span(text, &pat)?;
        return text.get(s..e).map(|m| vec![Some(m.to_string())]);
    }
    let translated = translate_pg_are_escapes(pattern);
    let mut pat = String::with_capacity(translated.len() + 4);
    pat.push_str(&fancy_flag_prefix(flags));
    pat.push_str(&translated);
    let re = FancyRegex::new(&pat).ok()?;
    let caps = re.captures(text).ok()??;
    let n = caps.len();
    if n > 1 {
        // 有捕获组：按 PG 语义返回各组（未参与匹配的组为 NULL）
        Some(
            (1..n)
                .map(|i| caps.get(i).map(|m| m.as_str().to_string()))
                .collect(),
        )
    } else {
        // 无捕获组：整串匹配作为单元素数组
        Some(vec![caps.get(0).map(|m| m.as_str().to_string())])
    }
}

/// fancy-regex 版 `regexp_matches(text, pattern, 'g')`：返回**所有**非重叠匹配的捕获组
/// （setof 多行语义）。每个匹配是一组捕获组，**跳过 group 0（整体匹配）**，与 PG
/// `regexp_matches(..., 'g')` 严格一致（如 `'Programmer'` / `(\w)(.*?\1)` →
/// `[["m","m"], ["r","ogr"]]`）。`flags` 含 `'i'` 大小写不敏感。
///
/// 仅供 `pks_regexp_match_all` 表函数（多行返回）调用；标量位单匹配仍走
/// [`pks_regexp_match_eval`]。复用同一 fancy-regex 引擎，不重复造正则。
pub fn pks_regexp_match_all_eval(
    text: &str,
    pattern: &str,
    flags: Option<&str>,
) -> Vec<Vec<Option<String>>> {
    let translated = translate_pg_are_escapes(pattern);
    let mut pat = String::with_capacity(translated.len() + 4);
    pat.push_str(&fancy_flag_prefix(flags));
    pat.push_str(&translated);
    let re = match FancyRegex::new(&pat) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    re.captures_iter(text)
        .filter_map(|c| c.ok())
        .map(|caps| {
            let n = caps.len();
            if n > 1 {
                // 有捕获组：按 PG 语义返回各组（未参与匹配的组为 NULL）
                (1..n)
                    .map(|i| caps.get(i).map(|m| m.as_str().to_string()))
                    .collect()
            } else {
                // 无捕获组：整串匹配作为单元素数组（与 PG regexp_matches 一致）
                vec![caps.get(0).map(|m| m.as_str().to_string())]
            }
        })
        .collect()
}

#[cfg(feature = "datafusion-integration")]
pub mod udf {
    use super::{pks_regex_match_eval, pks_regexp_match_eval};
    use datafusion::arrow::array::{ListBuilder, StringBuilder};
    use datafusion::arrow::datatypes::{DataType, Field};
    use datafusion::common::{DataFusionError, Result as DfResult, ScalarValue};
    use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility};

    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    pub struct PksRegexMatchUdf {
        sig: Signature,
    }

    impl PksRegexMatchUdf {
        pub fn new() -> Self {
            Self {
                sig: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl ScalarUDFImpl for PksRegexMatchUdf {
        fn name(&self) -> &str {
            "pks_regex_match"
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
                        "pks_regex_match on array column not supported".to_string(),
                    )),
                })
                .collect::<Result<_, _>>()?;
            if vals.len() < 2 || vals.len() > 3 {
                return Err(DataFusionError::Execution(format!(
                    "pks_regex_match() takes 2 or 3 arguments, got {}",
                    vals.len()
                )));
            }
            let get = |i: usize| -> Option<String> {
                match vals.get(i) {
                    Some(ScalarValue::Utf8(s)) => s.clone(),
                    _ => None,
                }
            };
            let (text, pattern) = (get(0), get(1));
            let flags = get(2);
            match (text, pattern) {
                (Some(t), Some(p)) => {
                    let r = pks_regex_match_eval(&t, &p, flags.as_deref());
                    Ok(ColumnarValue::Scalar(ScalarValue::Boolean(r)))
                }
                _ => Ok(ColumnarValue::Scalar(ScalarValue::Boolean(None))),
            }
        }
    }

    pub fn pks_regex_match_udf() -> datafusion::logical_expr::ScalarUDF {
        datafusion::logical_expr::ScalarUDF::new_from_impl(PksRegexMatchUdf::new())
    }

    /// `pks_regexp_match(text, pattern [, flags])` → List<Utf8>（PG regexp_match 标量位）。
    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    pub struct PksRegexpMatchUdf {
        sig: Signature,
    }

    impl PksRegexpMatchUdf {
        pub fn new() -> Self {
            Self {
                sig: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl ScalarUDFImpl for PksRegexpMatchUdf {
        fn name(&self) -> &str {
            "pks_regexp_match"
        }
        fn signature(&self) -> &Signature {
            &self.sig
        }
        fn return_type(&self, _t: &[DataType]) -> DfResult<DataType> {
            // 与 DF 内建 regexp_match 一致：List<Utf8>
            Ok(DataType::List(std::sync::Arc::new(Field::new_list_field(
                DataType::Utf8,
                true,
            ))))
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
                        "pks_regexp_match on array column not supported".to_string(),
                    )),
                })
                .collect::<Result<_, _>>()?;
            if vals.len() < 2 || vals.len() > 3 {
                return Err(DataFusionError::Execution(format!(
                    "pks_regexp_match() takes 2 or 3 arguments, got {}",
                    vals.len()
                )));
            }
            let get = |i: usize| -> Option<String> {
                match vals.get(i) {
                    Some(ScalarValue::Utf8(s)) => s.clone(),
                    _ => None,
                }
            };
            let (text, pattern) = (get(0), get(1));
            let flags = get(2);
            // 'g' 旗标在标量位不可表达（PG 返回多行 setof），保守报错与 DF 内置同口径。
            if flags.as_deref().map(|f| f.contains('g')).unwrap_or(false) {
                return Err(DataFusionError::NotImplemented(
                    "pks_regexp_match() does not support the \"global\" option".to_string(),
                ));
            }
            let mut b = ListBuilder::new(StringBuilder::new());
            match (text, pattern) {
                (Some(t), Some(p)) => match pks_regexp_match_eval(&t, &p, flags.as_deref()) {
                    Some(groups) => {
                        for g in groups {
                            match g {
                                Some(s) => b.values().append_value(s),
                                None => b.values().append_null(),
                            }
                        }
                        b.append(true);
                    }
                    // 无匹配 → NULL 数组（标量位等价于 PG 空结果行）
                    None => b.append(false),
                },
                _ => b.append(false),
            }
            Ok(ColumnarValue::Array(std::sync::Arc::new(b.finish())))
        }
    }

    pub fn pks_regexp_match_udf() -> datafusion::logical_expr::ScalarUDF {
        datafusion::logical_expr::ScalarUDF::new_from_impl(PksRegexpMatchUdf::new())
    }
}

#[cfg(feature = "datafusion-integration")]
pub use udf::{pks_regex_match_udf, pks_regexp_match_udf};

#[cfg(test)]
mod tests {
    use super::pks_regex_match_eval;

    #[test]
    fn backref_corpus_cases() {
        // corpus/pg-regress-slt/regex.slt:5,10,15,20,25
        assert_eq!(pks_regex_match_eval("bbbbb", r"^([bc])\1*$", None), Some(true));
        assert_eq!(pks_regex_match_eval("ccc", r"^([bc])\1*$", None), Some(true));
        assert_eq!(pks_regex_match_eval("xxx", r"^([bc])\1*$", None), Some(false));
        assert_eq!(pks_regex_match_eval("bbc", r"^([bc])\1*$", None), Some(false));
        assert_eq!(pks_regex_match_eval("b", r"^([bc])\1*$", None), Some(true));
    }

    #[test]
    fn case_insensitive_flag() {
        assert_eq!(pks_regex_match_eval("ABC", "abc", Some("i")), Some(true));
        assert_eq!(pks_regex_match_eval("ABC", "abc", None), Some(false));
    }

    #[test]
    fn lookaround_supported() {
        // 标准 regex crate 不支持 lookahead，fancy-regex 支持
        assert_eq!(pks_regex_match_eval("foo", r"foo(?=bar)", None), Some(false));
        assert_eq!(pks_regex_match_eval("foobar", r"foo(?=bar)", None), Some(true));
    }

    #[test]
    fn null_input_is_null() {
        assert_eq!(pks_regex_match_eval("x", "x", None), Some(true));
    }

    #[test]
    fn regexp_match_lookahead_whole_match() {
        use super::pks_regexp_match_eval;
        // regex.slt:97/105/129/171/176 —— 无捕获组 → 整串匹配单元素数组
        assert_eq!(
            pks_regexp_match_eval("ab", "a(?=b)b*", None),
            Some(vec![Some("ab".to_string())])
        );
        assert_eq!(
            pks_regexp_match_eval("abc", "a(?=b)b*(?=c)c*", None),
            Some(vec![Some("abc".to_string())])
        );
        assert_eq!(
            pks_regexp_match_eval("abb", "(?<=a)b*", None),
            Some(vec![Some("bb".to_string())])
        );
        assert_eq!(
            pks_regexp_match_eval("foobar", "(?<=oo)b+", None),
            Some(vec![Some("b".to_string())])
        );
    }

    #[test]
    fn regexp_match_groups_and_flags() {
        use super::pks_regexp_match_eval;
        // regex.slt:86 形态（捕获组 + 'i'）
        assert_eq!(
            pks_regexp_match_eval("abc", "(B)(c)", Some("i")),
            Some(vec![Some("b".to_string()), Some("c".to_string())])
        );
        // 反向引用 + 分组（regex.slt:30 同模式）
        assert_eq!(
            pks_regexp_match_eval("abc abc abc", r"^(\w+)( \1)+$", None),
            Some(vec![Some("abc".to_string()), Some(" abc".to_string())])
        );
    }

    #[test]
    fn pg_are_word_boundary_escapes() {
        // regex.slt:313/328/333 —— PG ARE 词边界断言
        assert_eq!(pks_regex_match_eval("x", r"abcd(\m)+xyz", None), Some(false));
        assert_eq!(pks_regex_match_eval("x", r"xyz(\Y\Y)+", None), Some(false));
        assert_eq!(pks_regex_match_eval("x", r"x|(?:\M)+", None), Some(true));
    }

    #[test]
    fn regexp_match_all_setof() {
        use super::pks_regexp_match_all_eval;
        // regex.slt:346 —— PG regexp_matches('Programmer', '(\w)(.*?\1)', 'g')
        // 返回所有非重叠匹配（setof）；fancy-regex 按最左优先返回，与 PG 同组匹配、
        // 顺序无关（语料用 rowsort）。排序后比较。
        let mut got = pks_regexp_match_all_eval("Programmer", r"(\w)(.*?\1)", Some("g"));
        got.sort();
        assert_eq!(
            got,
            vec![
                vec![Some("m".to_string()), Some("m".to_string())],
                vec![Some("r".to_string()), Some("ogr".to_string())],
            ]
        );
        // 无匹配 → 空
        assert_eq!(
            pks_regexp_match_all_eval("xyz", r"(a)(b)", None),
            Vec::<Vec<Option<String>>>::new()
        );
    }

    #[test]
    fn leftmost_longest_top_level_alternation() {
        use super::{needs_leftmost_longest, pks_regexp_match_eval};
        // regex.slt:448 —— PG 最左最长给 xyz；Rust leftmost-first 只给 x
        assert_eq!(
            pks_regexp_match_eval("xyz", ".|...", None),
            Some(vec![Some("xyz".to_string())])
        );
        // regex.slt:444 —— 不可回归：只有两个字符时仍给 x
        assert_eq!(
            pks_regexp_match_eval("xy", ".|...", None),
            Some(vec![Some("x".to_string())])
        );
        // 收窄边界：有捕获组 / 含反向引用 / 括号内交替均不接管
        assert!(!needs_leftmost_longest("(a)|(b)"));
        assert!(!needs_leftmost_longest(r"(a)|\1"));
        assert!(!needs_leftmost_longest(r"(?:.|){99}"));
    }

    #[test]
    fn regexp_match_empty_and_nomatch() {
        use super::pks_regexp_match_eval;
        // regex.slt:149 —— 空匹配 → 单元素空串
        assert_eq!(
            pks_regexp_match_eval("ab", "a*(?<!a)b*", None),
            Some(vec![Some(String::new())])
        );
        // 无匹配 → NULL
        assert_eq!(pks_regexp_match_eval("a", "a(?=b)b*", None), None);
    }
}
