//! plan71 批一：range/multirange 文本 B-tree 比较族——`range_text_cmp(a, b, op)`。
//!
//! 背景：`WHERE nmr = '{}'` / `nr < '[1.1,2.2)'` 等列×字面量比较，range 列
//! String 承载后直接走 Utf8 字典序比较——但 `'{}'`/`'{[,)}'` 右值被 DF
//! type_coercion 推成 json 解析（Execution error: invalid input syntax for
//! type json，full46 台账 multirangetypes 16 条 + rangetypes 2 条实锚）。
//! route 层把"range 语义词列 × range 文本字面量"的比较改写到本 UDF。
//!
//! PG range B-tree 序（rangetypes.slt:244-273 / multirangetypes.slt:383-495
//! 期望值逐组核对确认）：
//! - **empty 最小**（`nr <= 'empty'` → 只 empty；`nr >= 'empty'` → 非空全部）；
//! - 非空单 range：先 lo（无界=-inf 小于一切具体值），再 hi（无界=+inf），
//!   再 lower_inc/upper_inc（值相等时闭 > 开）；
//! - multirange：段列表字典序（逐段比，短前缀小）。
//! - 界值序：数值按 f64，其余字典序（bound_ord 同口径）。
//!
//! 渲染无关性：两侧都 parse 成 RangeParts 再比，不受 `[3,]`/`[3,)` 归一化
//! 差异影响。

#[cfg(feature = "datafusion-integration")]
use datafusion::arrow::datatypes::DataType;
#[cfg(feature = "datafusion-integration")]
use datafusion::common::{Result, ScalarValue};
#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::{
    ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, Volatility,
};

#[cfg(feature = "datafusion-integration")]
use super::range_constructors::{parse_range_text, RangeParts};

#[cfg(feature = "datafusion-integration")]
pub fn range_text_cmp_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(RangeTextCmpUdf)
}

#[cfg(feature = "datafusion-integration")]
#[derive(Debug, PartialEq, Eq, Hash)]
struct RangeTextCmpUdf;

/// 界值序：数值按 f64，其余字典序。
#[cfg(feature = "datafusion-integration")]
fn bound_ord(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(x), Ok(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        _ => a.cmp(b),
    }
}

/// 单 range 全序：empty 最小；非空 (lo,hi,lower_inc,upper_inc) 四元组。
#[cfg(feature = "datafusion-integration")]
fn cmp_range(a: &RangeParts, b: &RangeParts) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    if a.is_empty && b.is_empty {
        return Ordering::Equal;
    }
    if a.is_empty {
        return Ordering::Less;
    }
    if b.is_empty {
        return Ordering::Greater;
    }
    // lo：无界 < 有界
    let lo_ord = match (&a.lo, &b.lo) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(x), Some(y)) => bound_ord(x, y),
    };
    if lo_ord != Ordering::Equal {
        return lo_ord;
    }
    // lo 相等：lower_inc 大者小（闭界在前——PG btree：[1.. < (1..）
    let li = a
        .lower_inc
        .cmp(&b.lower_inc)
        .reverse();
    if li != Ordering::Equal {
        return li;
    }
    // hi：无界 > 有界
    let hi_ord = match (&a.hi, &b.hi) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => bound_ord(x, y),
    };
    if hi_ord != Ordering::Equal {
        return hi_ord;
    }
    a.upper_inc.cmp(&b.upper_inc).reverse()
}

/// multirange 段列表序：逐段 cmp_range，短前缀小。
#[cfg(feature = "datafusion-integration")]
fn parse_multirange_segments(s: &str) -> Option<Vec<RangeParts>> {
    let t = s.trim();
    if !(t.starts_with('{') && t.ends_with('}')) {
        return None;
    }
    let inner = &t[1..t.len() - 1];
    if inner.trim().is_empty() {
        return Some(Vec::new());
    }
    // 顶层逗号分割（括号深度感知）
    let mut segs: Vec<String> = Vec::new();
    {
        let b = inner.as_bytes();
        let mut depth = 0i32;
        let mut start = 0usize;
        for (i, &c) in b.iter().enumerate() {
            match c {
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                b',' if depth == 0 => {
                    segs.push(inner[start..i].trim().to_string());
                    start = i + 1;
                }
                _ => {}
            }
        }
        segs.push(inner[start..].trim().to_string());
    }
    let mut out = Vec::with_capacity(segs.len());
    for seg in segs {
        if seg.eq_ignore_ascii_case("empty") {
            continue;
        }
        out.push(parse_range_text(&seg)?);
    }
    Some(out)
}

#[cfg(feature = "datafusion-integration")]
fn cmp_multirange(a: &[RangeParts], b: &[RangeParts]) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    for (x, y) in a.iter().zip(b.iter()) {
        let o = cmp_range(x, y);
        if o != Ordering::Equal {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

#[cfg(feature = "datafusion-integration")]
impl ScalarUDFImpl for RangeTextCmpUdf {
    fn name(&self) -> &str {
        "range_text_cmp"
    }
    fn signature(&self) -> &Signature {
        static SIG: std::sync::OnceLock<Signature> = std::sync::OnceLock::new();
        SIG.get_or_init(|| Signature::variadic_any(Volatility::Immutable))
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Boolean)
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        use super::range_constructors::columnar_to_rows;
        let rows = columnar_to_rows(&args.args)?;
        let n = rows.first().map(|r| r.len()).unwrap_or(0);
        // 第三参：op 字符串（'='/</<=/>=/>/<>'）
        let op = rows
            .get(2)
            .and_then(|c| c.first())
            .map(|s| s.to_string())
            .unwrap_or_default();
        let mut out: Vec<Option<bool>> = Vec::with_capacity(n);
        for r in 0..n {
            let av = rows[0][r].clone();
            let bv = rows.get(1).map(|c| c[r].clone()).unwrap_or(ScalarValue::Null);
            let a_txt = super::range_constructors::sv_to_opt_string(&av);
            let b_txt = rows
                .get(1)
                .map(|c| super::range_constructors::sv_to_opt_string(&c[r]))
                .unwrap_or(None);
            let v = match (a_txt, b_txt) {
                (Some(a), Some(b)) => {
                    let is_mr_a = a.trim().starts_with('{');
                    let ord = if is_mr_a || b.trim().starts_with('{') {
                        match (parse_multirange_segments(&a), parse_multirange_segments(&b)) {
                            (Some(x), Some(y)) => Some(cmp_multirange(&x, &y)),
                            _ => None,
                        }
                    } else {
                        match (parse_range_text(&a), parse_range_text(&b)) {
                            (Some(x), Some(y)) => Some(cmp_range(&x, &y)),
                            _ => None,
                        }
                    };
                    ord.map(|o| match op.as_str() {
                        "=" => o == std::cmp::Ordering::Equal,
                        "<" => o == std::cmp::Ordering::Less,
                        "<=" => o != std::cmp::Ordering::Greater,
                        ">=" => o != std::cmp::Ordering::Less,
                        ">" => o == std::cmp::Ordering::Greater,
                        "<>" | "!=" => o != std::cmp::Ordering::Equal,
                        _ => false,
                    })
                }
                _ => None,
            };
            out.push(v);
        }
        if n <= 1 {
            Ok(ColumnarValue::Scalar(ScalarValue::Boolean(
                out.into_iter().next().flatten(),
            )))
        } else {
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::BooleanArray::from(out),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod tests {
    use super::*;
    use datafusion::logical_expr::ColumnarValue;
    use std::sync::Arc;

    fn s(v: &str) -> ColumnarValue {
        ColumnarValue::Scalar(ScalarValue::Utf8(Some(v.to_string())))
    }

    fn cmp(a: &str, b: &str, op: &str) -> Option<bool> {
        let udf = range_text_cmp_udf();
        let out = udf
            .invoke_with_args(ScalarFunctionArgs {
                args: vec![s(a), s(b), s(op)],
                arg_fields: vec![],
                number_rows: 1,
                return_field: Arc::new(datafusion::arrow::datatypes::Field::new(
                    "out",
                    DataType::Boolean,
                    true,
                )),
                config_options: Arc::new(Default::default()),
            })
            .unwrap();
        match out {
            ColumnarValue::Scalar(ScalarValue::Boolean(v)) => v,
            _ => None,
        }
    }

    #[test]
    fn empty_is_least() {
        assert_eq!(cmp("empty", "[1.1,2.2)", "<"), Some(true));
        assert_eq!(cmp("empty", "empty", "="), Some(true));
        assert_eq!(cmp("[1,2)", "empty", ">"), Some(true));
    }

    #[test]
    fn unbounded_lo_is_least() {
        // (,) lo=-inf < -1000
        assert_eq!(cmp("(,)", "[-1000.0,-1000.0]", "<"), Some(true));
        // (,5) lo 同 -inf；hi 5 < +inf → (,5) < (,)
        assert_eq!(cmp("(,5)", "(,)", "<"), Some(true));
        // [3,) lo=3 < lo=1000 → [3,) < [1000,1001]
        assert_eq!(cmp("[3,)", "[1000.0,1001.0]", "<"), Some(true));
    }

    #[test]
    fn inc_flag_tiebreak() {
        // lo 相等：闭界在前
        assert_eq!(cmp("[1,3)", "(1,3)", "<"), Some(true));
        // lo/hi 相等：upper 闭界在前
        assert_eq!(cmp("[1,3]", "[1,3)", "<"), Some(true));
        assert_eq!(cmp("[1,3)", "[1,3)", "="), Some(true));
    }

    #[test]
    fn multirange_lexicographic_segments() {
        // {} empty 最小
        assert_eq!(cmp("{}", "{(,)}", "<"), Some(true));
        // {(,5)} vs {(,)}：首段 hi 5 < +inf → 小
        assert_eq!(cmp("{(,5)}", "{(,)}", "<"), Some(true));
        // {[3,)} 唯一 >= 自身（vs '{[3,)}'）
        assert_eq!(cmp("{[3,)}", "{[3,)}", ">="), Some(true));
        assert_eq!(cmp("{[3,)}", "{(,5)}", ">"), Some(true));
        // 相等
        assert_eq!(cmp("{}", "{}", "="), Some(true));
    }

    #[test]
    fn normalization_insensitive() {
        // 装载归一化差（[3,] vs [3,)）不影响相等判定——渲染无关
        assert_eq!(cmp("[3,]", "[3,)", "="), Some(true));
    }
}
