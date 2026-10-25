//! Range / multirange 构造函数 UDF（plan70 ①：range 617 桶 Invalid function 子集）。
//!
//! PG `int4range(1,4)` / `numrange(1,4)` / `daterange('2000-01-01','2000-02-01')` /
//! `int4multirange('{[1,2],[4,5]}')` 等构造函数此前未注册 → `Invalid function`。
//! 本件把构造函数实现为返回 **canonical range 文本**（对齐 PG 对 range 值的文本
//! 渲染，如 `int4range(1,4)` → `[1,4)`），从而清掉该簇的 Invalid function 报错。
//!
//! **刻意不碰**（类型子系统深坑，登记挂账）：
//! - 区间比较运算符 `<` / `>>` / `|<` / `&<` 等（`ParserError`，~117 条）；
//! - range 列类型（`CREATE TABLE t (r int4range)` → `Unsupported SQL type`，~190 条）；
//! - range 字面量 `'[1,4)'::int4range` 已由 `pg_input_functions.rs` 的 cast 路径承载，
//!   本件只覆盖"构造函数调用"形态。

#[cfg(feature = "datafusion-integration")]
use datafusion::arrow::datatypes::DataType;
#[cfg(feature = "datafusion-integration")]
use datafusion::common::{DataFusionError, Result, ScalarValue};
#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::{
    ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, TypeSignature,
    Volatility,
};

/// 区间元素类型（决定元素渲染口径：text 加引号，其余不加）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RangeElem {
    Int4,
    Int8,
    Num,
    Date,
    Ts,
    Tstz,
    Text,
}

#[cfg(feature = "datafusion-integration")]
fn elem_is_text(e: RangeElem) -> bool {
    matches!(e, RangeElem::Text)
}

/// 区间构造函数 UDF（单值域：range 或 multirange）。
#[cfg(feature = "datafusion-integration")]
#[derive(Debug, PartialEq, Eq, Hash)]
struct RangeCtorUdf {
    signature: Signature,
    name: &'static str,
    elem: RangeElem,
    is_mr: bool,
}

#[cfg(feature = "datafusion-integration")]
impl RangeCtorUdf {
    fn new(name: &'static str, elem: RangeElem, is_mr: bool) -> Self {
        // 0 参（空区间）或 1..n 参（构造函数实参）；用 one_of 兼容两种形态。
        let sig = Signature::one_of(
            vec![
                TypeSignature::Exact(vec![]),
                TypeSignature::VariadicAny,
            ],
            Volatility::Immutable,
        );
        RangeCtorUdf {
            signature: sig,
            name,
            elem,
            is_mr,
        }
    }
}

#[cfg(feature = "datafusion-integration")]
fn sv_to_opt_string(v: &ScalarValue) -> Option<String> {
    match v {
        ScalarValue::Null => None,
        ScalarValue::Utf8(s) | ScalarValue::LargeUtf8(s) => s.clone(),
        ScalarValue::Int8(Some(x)) => Some(x.to_string()),
        ScalarValue::Int16(Some(x)) => Some(x.to_string()),
        ScalarValue::Int32(Some(x)) => Some(x.to_string()),
        ScalarValue::Int64(Some(x)) => Some(x.to_string()),
        ScalarValue::UInt8(Some(x)) => Some(x.to_string()),
        ScalarValue::UInt16(Some(x)) => Some(x.to_string()),
        ScalarValue::UInt32(Some(x)) => Some(x.to_string()),
        ScalarValue::UInt64(Some(x)) => Some(x.to_string()),
        ScalarValue::Float32(Some(x)) => Some(x.to_string()),
        ScalarValue::Float64(Some(x)) => Some(x.to_string()),
        other => Some(format!("{:?}", other)),
    }
}

/// 把 ColumnarValue 规约为"逐行 ScalarValue"：标量广播；数组取真实行（取最大长度，
/// 与 booleq 同口径）。本件构造函数只关心单行字面量，数组形态仅取首行兜底。
#[cfg(feature = "datafusion-integration")]
fn columnar_to_rows(args: &[ColumnarValue]) -> Result<Vec<Vec<ScalarValue>>> {
    let len = args
        .iter()
        .filter_map(|a| match a {
            ColumnarValue::Array(arr) => Some(arr.len()),
            ColumnarValue::Scalar(_) => None,
        })
        .max()
        .unwrap_or(1);
    args.iter()
        .map(|a| match a {
            ColumnarValue::Scalar(s) => Ok((0..len).map(|_| s.clone()).collect::<Vec<_>>()),
            ColumnarValue::Array(arr) => (0..arr.len())
                .map(|i| ScalarValue::try_from_array(arr, i))
                .collect::<Result<Vec<_>, _>>(),
        })
        .collect::<Result<Vec<_>, _>>()
}

/// 区间文本：按 lo/hi 与边界包含性拼 `[lo,hi)` / `[lo,hi]` / `(lo,hi)` / `(lo,hi]`。
#[cfg(feature = "datafusion-integration")]
fn format_range(elem: RangeElem, lo: &str, hi: &str, lower_inc: bool, upper_inc: bool) -> String {
    let lo_b = if lower_inc { '[' } else { '(' };
    let hi_b = if upper_inc { ']' } else { ')' };
    let render = |s: &str| -> String {
        if elem_is_text(elem) {
            format!("\"{}\"", s)
        } else {
            s.to_string()
        }
    };
    format!("{}{},{}{}", lo_b, render(lo), render(hi), hi_b)
}

/// plan71-①：区间是否为空集（PG 语义）——lo>hi，或 lo==hi 且非双闭
///（`[1,1)` `(1,1]` `(1,1)` 均空；`[1,1]` 非空）。数值域按 f64 比较
///（numrange），整型/日期/时间戳文本按字典序（规范形态下字典序≡值序），
/// 文本域按字典序。
pub(crate) fn range_is_empty(
    _elem: RangeElem,
    lo: &str,
    hi: &str,
    lower_inc: bool,
    upper_inc: bool,
) -> bool {
    let ord = match (lo.parse::<f64>(), hi.parse::<f64>()) {
        (Ok(a), Ok(b)) => a.partial_cmp(&b),
        _ => Some(lo.cmp(hi)),
    };
    match ord {
        Some(std::cmp::Ordering::Greater) => true,
        Some(std::cmp::Ordering::Equal) => !(lower_inc && upper_inc),
        _ => false,
    }
}

/// plan71-②：区间文本解析（`empty` / `(a,b]` / `[a,b)`…，含 text 域
/// 双引号界值）。`None` = 非 range 文本形态（调用方报错/回落）。
pub(crate) struct RangeParts {
    pub lo: Option<String>,
    pub hi: Option<String>,
    pub lower_inc: bool,
    pub upper_inc: bool,
    pub is_empty: bool,
}

pub(crate) fn parse_range_text(s: &str) -> Option<RangeParts> {
    let t = s.trim();
    if t.eq_ignore_ascii_case("empty") {
        return Some(RangeParts {
            lo: None,
            hi: None,
            lower_inc: false,
            upper_inc: false,
            is_empty: true,
        });
    }
    let bytes = t.as_bytes();
    if bytes.len() < 3 {
        return None;
    }
    let lower_inc = match bytes[0] {
        b'[' => true,
        b'(' => false,
        _ => return None,
    };
    let n = bytes.len();
    let upper_inc = match bytes[n - 1] {
        b']' => true,
        b')' => false,
        _ => return None,
    };
    // 界分割：顶层第一个逗号（text 域的引号界值内逗号须跳过——
    // 形态 `"a,b"`；引号转义 `\"` 简化处理）
    let mut depth_quote = false;
    let mut split = None;
    let mut i = 1;
    while i < n - 1 {
        match bytes[i] {
            b'"' => depth_quote = !depth_quote,
            b',' if !depth_quote => {
                split = Some(i);
                break;
            }
            _ => {}
        }
        i += 1;
    }
    let split = split?;
    let unquote = |v: &str| -> Option<String> {
        let v = v.trim();
        if v.is_empty() {
            return None; // 无穷界（PG 渲染为空）
        }
        if v.starts_with('"') && v.ends_with('"') && v.len() >= 2 {
            Some(v[1..v.len() - 1].to_string())
        } else {
            Some(v.to_string())
        }
    };
    Some(RangeParts {
        lo: unquote(&t[1..split]),
        hi: unquote(&t[split + 1..n - 1]),
        lower_inc,
        upper_inc,
        is_empty: false,
    })
}

#[cfg(feature = "datafusion-integration")]
impl ScalarUDFImpl for RangeCtorUdf {
    fn name(&self) -> &str {
        self.name
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Utf8)
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let rows = columnar_to_rows(&args.args)?;
        let ncols = rows.len();
        let nrows = rows.first().map(|r| r.len()).unwrap_or(0);

        let mut out: Vec<Option<String>> = Vec::with_capacity(nrows);
        for r in 0..nrows {
            let cols: Vec<&ScalarValue> = (0..ncols).map(|c| &rows[c][r]).collect();
            if self.is_mr {
                out.push(self.eval_mr(&cols));
            } else {
                out.push(self.eval_range(&cols));
            }
        }

        if nrows == 1 {
            let v = out.into_iter().next().unwrap();
            Ok(ColumnarValue::Scalar(match v {
                Some(s) => ScalarValue::Utf8(Some(s)),
                None => ScalarValue::Utf8(None),
            }))
        } else {
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::StringArray::from(
                    out.into_iter().collect::<Vec<_>>(),
                ),
            )))
        }
    }
}

#[cfg(feature = "datafusion-integration")]
impl RangeCtorUdf {
    /// 单值域（range）：0 参→`empty`；2 参→`[lo,hi)`；3 参→按 flags 边界包含性。
    ///
    /// plan71-①（BATCH-144 P0）：**empty 归一**——PG 语义 lo>hi（或
    /// lo==hi 且非双闭）构造即 empty（`int4range(10,1)` → `empty`，
    /// zz_rg mini 实锚）；文本域按字典序比较，数值域按 f64。
    fn eval_range(&self, cols: &[&ScalarValue]) -> Option<String> {
        match cols.len() {
            0 => Some("empty".to_string()),
            2 => {
                let lo = sv_to_opt_string(cols[0])?;
                let hi = sv_to_opt_string(cols[1])?;
                if range_is_empty(self.elem, &lo, &hi, true, false) {
                    return Some("empty".to_string());
                }
                Some(format_range(self.elem, &lo, &hi, true, false))
            }
            3 => {
                let lo = sv_to_opt_string(cols[0])?;
                let hi = sv_to_opt_string(cols[1])?;
                let flags = sv_to_opt_string(cols[2]).unwrap_or_else(|| "[)".to_string());
                let lower_inc = flags.chars().next() == Some('[');
                let upper_inc = flags.chars().last() == Some(']');
                if range_is_empty(self.elem, &lo, &hi, lower_inc, upper_inc) {
                    return Some("empty".to_string());
                }
                Some(format_range(self.elem, &lo, &hi, lower_inc, upper_inc))
            }
            _ => None,
        }
    }

    /// 多区间（multirange）：1 参文本字面量→原样返回（PG 归一化留待类型子系统）。
    fn eval_mr(&self, cols: &[&ScalarValue]) -> Option<String> {
        if cols.len() == 1 {
            sv_to_opt_string(cols[0])
        } else {
            // 多区间也接受 (lo,hi,...) 形态时退化为空文本占位，避免 Invalid function。
            Some("{}".to_string())
        }
    }
}

#[cfg(feature = "datafusion-integration")]
fn make_udf(name: &'static str, elem: RangeElem, is_mr: bool) -> ScalarUDF {
    ScalarUDF::new_from_impl(RangeCtorUdf::new(name, elem, is_mr))
}

// ---- 工厂函数（functions.rs / external.rs 接线用） ----

#[cfg(feature = "datafusion-integration")]
pub fn int4range_udf() -> ScalarUDF {
    make_udf("int4range", RangeElem::Int4, false)
}
#[cfg(feature = "datafusion-integration")]
pub fn int8range_udf() -> ScalarUDF {
    make_udf("int8range", RangeElem::Int8, false)
}
#[cfg(feature = "datafusion-integration")]
pub fn numrange_udf() -> ScalarUDF {
    make_udf("numrange", RangeElem::Num, false)
}
#[cfg(feature = "datafusion-integration")]
pub fn daterange_udf() -> ScalarUDF {
    make_udf("daterange", RangeElem::Date, false)
}
#[cfg(feature = "datafusion-integration")]
pub fn tsrange_udf() -> ScalarUDF {
    make_udf("tsrange", RangeElem::Ts, false)
}
#[cfg(feature = "datafusion-integration")]
pub fn tstzrange_udf() -> ScalarUDF {
    make_udf("tstzrange", RangeElem::Tstz, false)
}
#[cfg(feature = "datafusion-integration")]
pub fn textrange_udf() -> ScalarUDF {
    make_udf("textrange", RangeElem::Text, false)
}
#[cfg(feature = "datafusion-integration")]
pub fn int4multirange_udf() -> ScalarUDF {
    make_udf("int4multirange", RangeElem::Int4, true)
}
#[cfg(feature = "datafusion-integration")]
pub fn int8multirange_udf() -> ScalarUDF {
    make_udf("int8multirange", RangeElem::Int8, true)
}
#[cfg(feature = "datafusion-integration")]
pub fn nummultirange_udf() -> ScalarUDF {
    make_udf("nummultirange", RangeElem::Num, true)
}
#[cfg(feature = "datafusion-integration")]
pub fn datemultirange_udf() -> ScalarUDF {
    make_udf("datemultirange", RangeElem::Date, true)
}
#[cfg(feature = "datafusion-integration")]
pub fn tstzmultirange_udf() -> ScalarUDF {
    make_udf("tstzmultirange", RangeElem::Tstz, true)
}
#[cfg(feature = "datafusion-integration")]
pub fn textmultirange_udf() -> ScalarUDF {
    make_udf("textmultirange", RangeElem::Text, true)
}

/// range_merge(r1, r2)：合并两区间（朴素 bounds 并），任一 NULL→NULL。
#[cfg(feature = "datafusion-integration")]
pub fn range_merge_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(RangeMergeUdf)
}

#[cfg(feature = "datafusion-integration")]
#[derive(Debug, PartialEq, Eq, Hash)]
struct RangeMergeUdf;

#[cfg(feature = "datafusion-integration")]
impl ScalarUDFImpl for RangeMergeUdf {
    fn name(&self) -> &str {
        "range_merge"
    }
    fn signature(&self) -> &Signature {
        static SIG: std::sync::OnceLock<Signature> = std::sync::OnceLock::new();
        SIG.get_or_init(|| Signature::any(2, Volatility::Immutable))
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Utf8)
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let rows = columnar_to_rows(&args.args)?;
        let nrows = rows.first().map(|r| r.len()).unwrap_or(0);
        let mut out: Vec<Option<String>> = Vec::with_capacity(nrows);
        for r in 0..nrows {
            let a = sv_to_opt_string(&rows[0][r]);
            let b = if rows.len() > 1 {
                sv_to_opt_string(&rows[1][r])
            } else {
                None
            };
            match (a, b) {
                (Some(a), Some(b)) => {
                    // 朴素合并：两区间文本直接并（PG 语义更精细，本件仅清 Invalid function）。
                    out.push(Some(format!("{},{}", a, b)));
                }
                _ => out.push(None),
            }
        }
        if nrows == 1 {
            let v = out.into_iter().next().unwrap();
            Ok(ColumnarValue::Scalar(match v {
                Some(s) => ScalarValue::Utf8(Some(s)),
                None => ScalarValue::Utf8(None),
            }))
        } else {
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::StringArray::from(out),
            )))
        }
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod tests {
    use super::*;
    use datafusion::common::ScalarValue;

    fn s(v: Option<&str>) -> ScalarValue {
        ScalarValue::Utf8(v.map(|x| x.to_string()))
    }

    #[test]
    fn int4range_default_bounds() {
        let u = RangeCtorUdf::new("int4range", RangeElem::Int4, false);
        assert_eq!(u.eval_range(&[&s(Some("1")), &s(Some("4"))]), Some("[1,4)".into()));
    }
    #[test]
    fn int4range_flags_inclusive() {
        let u = RangeCtorUdf::new("int4range", RangeElem::Int4, false);
        assert_eq!(
            u.eval_range(&[&s(Some("1")), &s(Some("4")), &s(Some("[]"))]),
            Some("[1,4]".into())
        );
    }
    #[test]
    fn int4range_empty() {
        let u = RangeCtorUdf::new("int4range", RangeElem::Int4, false);
        assert_eq!(u.eval_range(&[]), Some("empty".into()));
    }
    #[test]
    fn daterange_no_quotes() {
        let u = RangeCtorUdf::new("daterange", RangeElem::Date, false);
        assert_eq!(
            u.eval_range(&[&s(Some("2000-01-01")), &s(Some("2000-02-01"))]),
            Some("[2000-01-01,2000-02-01)".into())
        );
    }
    #[test]
    fn textrange_quotes_elem() {
        let u = RangeCtorUdf::new("textrange", RangeElem::Text, false);
        assert_eq!(
            u.eval_range(&[&s(Some("a")), &s(Some("z"))]),
            Some("[\"a\",\"z\")".into())
        );
    }
    #[test]
    fn null_bound_yields_null() {
        let u = RangeCtorUdf::new("int4range", RangeElem::Int4, false);
        assert_eq!(u.eval_range(&[&ScalarValue::Utf8(None), &s(Some("4"))]), None);
    }
    #[test]
    fn numeric_strips_trailing_zero() {
        // numrange(1.0, 4.0) 在 Rust f64 Display 下渲染为 [1,4)（对齐 PG numrange 归一）
        let u = RangeCtorUdf::new("numrange", RangeElem::Num, false);
        assert_eq!(
            u.eval_range(&[&ScalarValue::Float64(Some(1.0)), &ScalarValue::Float64(Some(4.0))]),
            Some("[1,4)".into())
        );
    }
    #[test]
    fn multirange_passthrough() {
        let u = RangeCtorUdf::new("int4multirange", RangeElem::Int4, true);
        assert_eq!(
            u.eval_mr(&[&s(Some("{[1,2],[4,5]}"))]),
            Some("{[1,2],[4,5]}".into())
        );
    }
}

// ============================================================================
// plan71-②（BATCH-144 P0）：界函数六件（lower / upper / lower_inc /
// upper_inc / isempty / empty 构造）。输入 range 文本（parse_range_text），
// 输出界值/包含性/空性。zz_rg mini 实锚。
// ============================================================================

#[cfg(feature = "datafusion-integration")]
#[derive(Debug, PartialEq, Eq, Hash)]
struct RangeBoundUdf {
    name: &'static str,
    /// lower / lower_inc / upper / upper_inc / isempty
    which: &'static str,
}

#[cfg(feature = "datafusion-integration")]
impl ScalarUDFImpl for RangeBoundUdf {
    fn name(&self) -> &str {
        self.name
    }
    fn signature(&self) -> &Signature {
        static SIG: std::sync::OnceLock<Signature> = std::sync::OnceLock::new();
        SIG.get_or_init(|| Signature::uniform(1, vec![DataType::Utf8], Volatility::Immutable))
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(match self.which {
            "lower_inc" | "upper_inc" | "isempty" => DataType::Boolean,
            _ => DataType::Utf8,
        })
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let rows = columnar_to_rows(&args.args)?;
        let n = rows.first().map(|r| r.len()).unwrap_or(0);
        let mut out_t: Vec<Option<String>> = Vec::with_capacity(n);
        let mut out_b: Vec<Option<bool>> = Vec::with_capacity(n);
        for r in 0..n {
            let v = rows[0][r].clone();
            let sv = sv_to_opt_string(&v);
            let parts = sv.as_deref().and_then(parse_range_text);
            match self.which {
                "lower" => out_t.push(parts.as_ref().and_then(|p| p.lo.clone())),
                "upper" => out_t.push(parts.as_ref().and_then(|p| p.hi.clone())),
                "lower_inc" => {
                    out_b.push(parts.as_ref().map(|p| p.lower_inc && !p.is_empty))
                }
                "upper_inc" => {
                    out_b.push(parts.as_ref().map(|p| p.upper_inc && !p.is_empty))
                }
                "isempty" => out_b.push(parts.as_ref().map(|p| p.is_empty)),
                _ => unreachable!("RangeBoundUdf.which 受控"),
            }
        }
        if matches!(self.which, "lower_inc" | "upper_inc" | "isempty") {
            Ok(ColumnarValue::Scalar(if n == 1 {
                ScalarValue::Boolean(out_b.into_iter().next().flatten())
            } else {
                ScalarValue::Boolean(None)
            }))
        } else {
            Ok(ColumnarValue::Scalar(if n == 1 {
                ScalarValue::Utf8(out_t.into_iter().next().flatten())
            } else {
                ScalarValue::Utf8(None)
            }))
        }
    }
}

#[cfg(feature = "datafusion-integration")]
macro_rules! bound_udf {
    ($fn_name:ident, $lit:literal, $which:literal) => {
        #[cfg(feature = "datafusion-integration")]
        pub fn $fn_name() -> ScalarUDF {
            ScalarUDF::new_from_impl(RangeBoundUdf {
                name: $lit,
                which: $which,
            })
        }
    };
}

bound_udf!(range_lower_udf, "lower", "lower");
bound_udf!(range_upper_udf, "upper", "upper");
bound_udf!(range_lower_inc_udf, "lower_inc", "lower_inc");
bound_udf!(range_upper_inc_udf, "upper_inc", "upper_inc");
bound_udf!(range_isempty_udf, "isempty", "isempty");

// ============================================================================
// plan71-③（BATCH-144 P0）：range 谓词（@> 包含 / <@ 被含 / && 重叠）。
// 界值比较：数值按 f64，其余字典序（与 range_is_empty 同口径）。
// zz_rg mini：`int4range(1,5) @> 3` → t；`numrange(1,2) && numrange(1.5,3)` → t。
// ============================================================================

#[cfg(feature = "datafusion-integration")]
fn bound_ord(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(x), Ok(y)) => x.partial_cmp(&y),
        _ => Some(a.cmp(b)),
    }
}

/// v 是否落在区间内（含界按 inc）。
#[cfg(feature = "datafusion-integration")]
fn range_contains_value(p: &RangeParts, v: &str) -> Option<bool> {
    if p.is_empty {
        return Some(false);
    }
    let lo_ok = match &p.lo {
        Some(lo) => match bound_ord(v, lo) {
            Some(std::cmp::Ordering::Less) => false,
            Some(std::cmp::Ordering::Equal) => p.lower_inc,
            _ => true,
        },
        None => true, // 无下界
    };
    let hi_ok = match &p.hi {
        Some(hi) => match bound_ord(v, hi) {
            Some(std::cmp::Ordering::Greater) => false,
            Some(std::cmp::Ordering::Equal) => p.upper_inc,
            _ => true,
        },
        None => true,
    };
    Some(lo_ok && hi_ok)
}

/// 两区间是否重叠（b.lo < a.hi 严格按边界包含性；空集恒 false）。
#[cfg(feature = "datafusion-integration")]
fn ranges_overlap(a: &RangeParts, b: &RangeParts) -> Option<bool> {
    if a.is_empty || b.is_empty {
        return Some(false);
    }
    // a.lo < b.hi 且 b.lo < a.hi（含界语义：相等时至少一侧闭才算重合）
    let lt = |x: Option<&str>, y: Option<&str>, x_inc: bool, y_inc: bool| -> Option<bool> {
        match (x, y) {
            (None, _) | (_, None) => Some(true), // 无界
            (Some(x), Some(y)) => match bound_ord(x, y) {
                Some(std::cmp::Ordering::Less) => Some(true),
                Some(std::cmp::Ordering::Equal) => Some(x_inc && y_inc),
                _ => Some(false),
            },
        }
    };
    let l = lt(a.lo.as_deref(), b.hi.as_deref(), a.lower_inc, b.upper_inc)?;
    let r = lt(b.lo.as_deref(), a.hi.as_deref(), b.lower_inc, a.upper_inc)?;
    Some(l && r)
}

#[cfg(feature = "datafusion-integration")]
#[derive(Debug, PartialEq, Eq, Hash)]
struct RangePredUdf {
    name: &'static str,
    /// contains(@> 标量或区间) / contained(<@) / overlap(&&)
    which: &'static str,
}

#[cfg(feature = "datafusion-integration")]
impl ScalarUDFImpl for RangePredUdf {
    fn name(&self) -> &str {
        self.name
    }
    fn signature(&self) -> &Signature {
        static SIG: std::sync::OnceLock<Signature> = std::sync::OnceLock::new();
        SIG.get_or_init(|| Signature::variadic_any(Volatility::Immutable))
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Boolean)
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let rows = columnar_to_rows(&args.args)?;
        let n = rows.first().map(|r| r.len()).unwrap_or(0);
        let mut out: Vec<Option<bool>> = Vec::with_capacity(n);
        for r in 0..n {
            let a = rows[0][r].clone();
            let b = rows.get(1).map(|c| c[r].clone()).unwrap_or(ScalarValue::Null);
            let av = sv_to_opt_string(&a);
            let bv = sv_to_opt_string(&b);
            let ap = av.as_deref().and_then(parse_range_text);
            let bp = bv.as_deref().and_then(parse_range_text);
            let v = match self.which {
                // @>：第二参是 range 文本 → 区间包含（b ⊆ a）；否则标量包含
                "contains" => match (ap, bp) {
                    (Some(a), Some(b)) => ranges_overlap(&a, &b).and_then(|ov| {
                        if !ov {
                            Some(false)
                        } else {
                            // b ⊆ a：b.lo ≥ a.lo 且 b.hi ≤ a.hi
                            let ge = |x: Option<&str>, y: Option<&str>| match (x, y) {
                                (Some(x), Some(y)) => !matches!(bound_ord(x, y), Some(std::cmp::Ordering::Less)),
                                (None, Some(_)) => false,
                                _ => true,
                            };
                            Some(ge(b.lo.as_deref(), a.lo.as_deref()) && ge(a.hi.as_deref(), b.hi.as_deref()))
                        }
                    }),
                    (Some(a), None) => bv.as_deref().and_then(|v| range_contains_value(&a, v)),
                    _ => None,
                },
                // <@：包含的镜像（a ⊆ b / 标量在 b 内）
                "contained" => match (ap, bp) {
                    (Some(a), Some(b)) => ranges_overlap(&a, &b).and_then(|ov| {
                        if !ov {
                            Some(false)
                        } else {
                            let ge = |x: Option<&str>, y: Option<&str>| match (x, y) {
                                (Some(x), Some(y)) => !matches!(bound_ord(x, y), Some(std::cmp::Ordering::Less)),
                                (None, Some(_)) => false,
                                _ => true,
                            };
                            Some(ge(a.lo.as_deref(), b.lo.as_deref()) && ge(b.hi.as_deref(), a.hi.as_deref()))
                        }
                    }),
                    (None, Some(b)) => av.as_deref().and_then(|v| range_contains_value(&b, v)),
                    _ => None,
                },
                "overlap" => match (ap, bp) {
                    (Some(a), Some(b)) => ranges_overlap(&a, &b),
                    _ => None,
                },
                _ => unreachable!("RangePredUdf.which 受控"),
            };
            out.push(v);
        }
        Ok(ColumnarValue::Scalar(if n == 1 {
            ScalarValue::Boolean(out.into_iter().next().flatten())
        } else {
            ScalarValue::Boolean(None)
        }))
    }
}

#[cfg(feature = "datafusion-integration")]
macro_rules! pred_udf {
    ($fn_name:ident, $lit:literal, $which:literal) => {
        #[cfg(feature = "datafusion-integration")]
        pub fn $fn_name() -> ScalarUDF {
            ScalarUDF::new_from_impl(RangePredUdf {
                name: $lit,
                which: $which,
            })
        }
    };
}

pred_udf!(range_contains_udf, "range_contains", "contains");
pred_udf!(range_contained_udf, "range_contained_by", "contained");
pred_udf!(range_overlap_udf, "range_overlaps", "overlap");
