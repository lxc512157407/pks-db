//! match_against UDF（自 math_functions.rs 1:1 下沉）：入口 + impl + tests 原样聚合。

// BATCH-29：match_against UDF（MySQL MATCH...AGAINST 全文检索，fulltext_order_by
// 17 + fulltext_left_join 10 + ctype_ucs 1 = 28 条 "Unsupported ast node:
// MatchAgainst"）。方案 = 文本层改写（parser.rs 把 MATCH(c) AGAINST('x'[ IN
// BOOLEAN MODE]) 改写成 match_against(c, 'x'[, true])，B13 双引号/B16 函数降级
// 同款先例），本 UDF 行级简化计分（无倒排索引——语料全部 statement ok 块只求
// 过滤/排序不报错，非与 MySQL 逐位对账面）：
// - 自然语言模式：列文本分词（小写、非字母数字切）后 query 各词的命中率
//   （命中词数/总词数，全命中 1.0）
// - 布尔模式：`+w` 必含（缺→0 分）、`-w` 排除（含→0 分）、`w*` 前缀、裸词
//   可含（每命中 +0.5，封顶 1.0）
#[cfg(feature = "datafusion-integration")]
pub fn match_against_udf() -> datafusion::logical_expr::ScalarUDF {
    datafusion::logical_expr::ScalarUDF::new_from_impl(match_against_udf_impl::MatchAgainstUdf::new())
}

#[cfg(feature = "datafusion-integration")]
mod match_against_udf_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    fn tokenize(s: &str) -> Vec<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(|t| t.to_string())
            .collect()
    }

    pub(super) fn score_of(cols_text: &str, query: &str, boolean: bool) -> f64 {
        let doc = tokenize(cols_text);
        if doc.is_empty() {
            return 0.0;
        }
        let contains = |w: &str| doc.iter().any(|t| t == w);
        let prefix = |p: &str| doc.iter().any(|t| t.starts_with(p));
        if !boolean {
            // 自然语言：query 词命中率
            let words = tokenize(query);
            if words.is_empty() {
                return 0.0;
            }
            let hit = words.iter().filter(|w| contains(w)).count();
            return hit as f64 / words.len() as f64;
        }
        // 布尔模式：+必含 / -排除 / w* 前缀 / 裸词可含
        let mut required = 0usize;
        let mut required_hit = 0usize;
        let mut score = 0.0f64;
        for term in query.split_whitespace() {
            let (op, body) = match term.as_bytes().first() {
                Some(b'+') => ('+', &term[1..]),
                Some(b'-') => ('-', &term[1..]),
                _ => (' ', term),
            };
            if body.is_empty() {
                continue;
            }
            let wildcard = body.ends_with('*');
            let stem = body.trim_end_matches('*');
            if stem.is_empty() {
                continue;
            }
            let hit = if wildcard { prefix(stem) } else { contains(stem) };
            match op {
                '+' => {
                    required += 1;
                    if !hit {
                        return 0.0;
                    }
                    required_hit += 1;
                }
                '-' => {
                    if hit {
                        return 0.0;
                    }
                }
                _ => {
                    if hit {
                        score += 0.5;
                    }
                }
            }
        }
        if required > 0 {
            // 必含词全中才有基础分
            if required_hit == required {
                score += 1.0;
            }
        }
        score.min(1.0)
    }

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct MatchAgainstUdf {
        signature: Signature,
    }

    impl MatchAgainstUdf {
        pub fn new() -> Self {
            MatchAgainstUdf {
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    impl Default for MatchAgainstUdf {
        fn default() -> Self {
            Self::new()
        }
    }

    impl ScalarUDFImpl for MatchAgainstUdf {
        fn name(&self) -> &str {
            "match_against"
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Float64)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            // 契约（parser.rs 改写产出）：前 N-2 列文本 + query + Boolean 布尔标志
            if args.args.len() < 3 {
                return Err(DataFusionError::Execution(
                    "match_against() requires (cols.., query, boolean)".to_string(),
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
            let ncols = rows.len() - 2;
            let mut outs: Vec<Option<f64>> = Vec::with_capacity(len);
            for i in 0..len {
                // BATCH-43 附修：同上越界防御（短数组按 false/NULL 分支短路）
                let boolean = matches!(
                    rows.get(ncols + 1).and_then(|c| c.get(i)),
                    Some(ScalarValue::Boolean(Some(true)))
                );
                let query = match rows.get(ncols).and_then(|c| c.get(i)) {
                    Some(ScalarValue::Utf8(Some(s))) | Some(ScalarValue::LargeUtf8(Some(s))) => s.clone(),
                    _ => {
                        outs.push(None);
                        continue;
                    }
                };
                let mut merged = String::new();
                let mut any_null = false;
                for col in &rows[..ncols] {
                    // BATCH-43 附修：数组参量长度可短于 max(len)（DF 允许标量/
                    // 数组混参广播，本 UDF 未走 materialize 广播而是原样索引）
                    // ——越界列按 NULL 处理（any_null），防 panic（SLT sweep
                    // 实锤 col[i] 索引越界 panic 拦整批跑）。
                    let cell = match col.get(i) {
                        Some(c) => c,
                        None => {
                            any_null = true;
                            continue;
                        }
                    };
                    match cell {
                        ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
                            merged.push(' ');
                            merged.push_str(s);
                        }
                        ScalarValue::Null => any_null = true,
                        _ => {}
                    }
                }
                if any_null && merged.trim().is_empty() {
                    outs.push(None);
                    continue;
                }
                outs.push(Some(score_of(&merged, &query, boolean)));
            }
            Ok(ColumnarValue::Array(Arc::new(
                datafusion::arrow::array::Float64Array::from(outs),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod match_against_udf_tests {
    use super::match_against_udf_impl::score_of;

    #[test]
    fn natural_language_hit_rate() {
        assert_eq!(score_of("steve is cool", "steve", false), 1.0);
        assert_eq!(score_of("table test", "steve", false), 0.0);
        // 多词命中率
        assert!((score_of("steve is", "steve cool", false) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn boolean_required_and_exclude() {
        assert_eq!(score_of("+abc text", "+abc", true), 1.0);
        assert_eq!(score_of("other text", "+abc", true), 0.0);
        assert_eq!(score_of("abc x", "+abc -x", true), 0.0);
        assert_eq!(score_of("abc y", "+abc -x", true), 1.0);
    }

    #[test]
    fn boolean_prefix_wildcard() {
        assert_eq!(score_of("testing table", "test*", true), 0.5);
        assert_eq!(score_of("other", "test*", true), 0.0);
    }

    #[test]
    fn case_insensitive_tokenization() {
        assert_eq!(score_of("STEVE IS Cool", "steve", false), 1.0);
    }
}
