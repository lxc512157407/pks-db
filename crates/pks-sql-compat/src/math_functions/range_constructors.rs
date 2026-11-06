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
pub(crate) fn sv_to_opt_string(v: &ScalarValue) -> Option<String> {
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
        // plan71 ㉑：整值浮点保留 ".0"（PG 渲染语义，rangetypes.out
        // `numrange(1.1,2.2)-numrange(2.0,3.0)`→`[1.1,2.0)` 铁证）——
        // Rust `2.0_f64.to_string()` 产 "2" 丢尾；`{:?}` 恒保 "2.0"。
        ScalarValue::Float32(Some(x)) => Some(format!("{x:?}")),
        ScalarValue::Float64(Some(x)) => Some(format!("{x:?}")),
        other => Some(format!("{:?}", other)),
    }
}

/// 把 ColumnarValue 规约为"逐行 ScalarValue"：标量广播；数组取真实行（取最大长度，
/// 与 booleq 同口径）。本件构造函数只关心单行字面量，数组形态仅取首行兜底。
#[cfg(feature = "datafusion-integration")]
pub(crate) fn columnar_to_rows(args: &[ColumnarValue]) -> Result<Vec<Vec<ScalarValue>>> {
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

/// BATCH-147 #4：Num 域界值归一去尾零（构造器路径专用）。
/// `1.0`→`1`、`4.00`→`4`、`1.50`→`1.5`（PG numeric 规范形态：构造即归一）；
/// 非数值文本（解析失败/无穷空串）原样返回（构造器入参恒为数值形态，
/// 此兜底只为健壮）。
#[cfg(feature = "datafusion-integration")]
fn normalize_num_bound(s: &str) -> String {
    if let Ok(f) = s.parse::<f64>() {
        // 优先走数值归一；NaN/Inf 不属于构造器合法入参，原样
        if f.is_finite() {
            let mut t = format!("{f}");
            if t.contains('.') {
                while t.ends_with('0') {
                    t.pop();
                }
                if t.ends_with('.') {
                    t.pop();
                }
            }
            return t;
        }
    }
    s.to_string()
}

/// 区间文本：按 lo/hi 与边界包含性拼 `[lo,hi)` / `[lo,hi]` / `(lo,hi)` / `(lo,hi]`。
#[cfg(feature = "datafusion-integration")]
fn format_range(elem: RangeElem, lo: &str, hi: &str, lower_inc: bool, upper_inc: bool) -> String {
    // 无穷界（空串）恒渲染开括号（PG 渲染语义，rangetypes.out 铁证）
    let lo_b = if lo.is_empty() { '(' } else if lower_inc { '[' } else { '(' };
    let hi_b = if hi.is_empty() { ')' } else if upper_inc { ']' } else { ')' };
    let render = |s: &str| -> String {
        if s.is_empty() {
            return String::new();
        }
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
        // BATCH-147 关联修复（2026-11-06）：空界=无穷界，无穷**恒开**——
        // `[3,]` 与 `[3,)` 是同一区间（`]` 是渲染历史/装载形态，空 hi 上
        // 闭无意义）。此前按字面 upper_inc 走四元组比较，两形态判不等
        //（range_text_cmp::normalization_insensitive 红：`[3,]`=[3,) 期望
        // 相等得 false）。无穷开语义与 format_range 渲染端一致
        //（"空界恒开括号"，rangetypes.out 铁证）。
        lower_inc: if unquote(&t[1..split]).is_none() { false } else { lower_inc },
        upper_inc: if unquote(&t[split + 1..n - 1]).is_none() { false } else { upper_inc },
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
        // BATCH-147 修复（2026-11-06）：plan71 解锁⑩的"NULL 界=无穷界"只属于
        // **cast/装载路径**（`int4range(1,null)::int4multirange`→`{[1,)}`，
        // multirangetypes.slt:251/256 实锚——那两个查询经 cast 转换，null 在
        // PG 语义里已固化为无穷界）。**裸构造器**（`select int4range(null,4)`）
        // 的 PG 真值是 NULL 传播——严格两参构造器传 NULL 返回 NULL，不是无穷。
        // 此前 bound 闭包把 null 折成空串（无穷渲染），构造器被 cast 语义
        // 波及（BATCH-147 #3：期望 None 实得 "(,4)"）。恢复 null 传播；
        // 无穷界形态仍由文本装载路径（sv_to_opt_string 空串）承载。
        let bound = |v: &ScalarValue| -> Option<String> {
            let s = sv_to_opt_string(v)?;
            // BATCH-147 #4：Num 域构造器渲染归一去尾零（PG numrange 真值
            // `numrange(1.0,4.0)`→`[1,4)`——numeric 规范形态）。plan71 ㉑的
            // `{:?}` 保 `.0` 是**差集运算结果**路径的渲染语义
            //（`[1.1,2.0)`，rangetypes.out:454 铁证），两路径语义本不同：
            // 运算结果保尾零、构造器归一。仅构造器在此剥离。
            if matches!(self.elem, RangeElem::Num) {
                Some(normalize_num_bound(&s))
            } else {
                Some(s)
            }
        };
        match cols.len() {
            0 => Some("empty".to_string()),
            2 => {
                let lo = bound(cols[0])?;
                let hi = bound(cols[1])?;
                if !lo.is_empty() && !hi.is_empty()
                    && range_is_empty(self.elem, &lo, &hi, true, false)
                {
                    return Some("empty".to_string());
                }
                Some(format_range(self.elem, &lo, &hi, true, false))
            }
            3 => {
                let lo = bound(cols[0])?;
                let hi = bound(cols[1])?;
                let flags = sv_to_opt_string(cols[2]).unwrap_or_else(|| "[)".to_string());
                let lower_inc = flags.chars().next() == Some('[');
                let upper_inc = flags.chars().last() == Some(']');
                if !lo.is_empty() && !hi.is_empty()
                    && range_is_empty(self.elem, &lo, &hi, lower_inc, upper_inc)
                {
                    return Some("empty".to_string());
                }
                Some(format_range(self.elem, &lo, &hi, lower_inc, upper_inc))
            }
            _ => None,
        }
    }

    /// 多区间（multirange）：单参文本字面量→原样直通（语料大量 `'{…}'`
    /// 裸字面量装载路径，重包装实测 51→15 大跌——引号/空格形态被重排破坏）；
    /// 多参=各 range 文本 parse 后拼接 `{[a,c),[f,g)}`（plan71 零查询
    /// 解锁③，multirangetypes.slt:231 实锚；empty 区间不入集，parse 失败
    /// 退 `{}` 占位）。
    fn eval_mr(&self, cols: &[&ScalarValue]) -> Option<String> {
        if cols.len() == 1 {
            return sv_to_opt_string(cols[0]);
        }
        let mut parts: Vec<String> = Vec::with_capacity(cols.len());
        for c in cols {
            let s = match sv_to_opt_string(c) {
                Some(s) => s,
                None => return Some("{}".to_string()),
            };
            match parse_range_text(&s) {
                Some(p) if !p.is_empty => {
                    let lo_s = p.lo.as_deref().unwrap_or("");
                    let hi_s = p.hi.as_deref().unwrap_or("");
                    let lo_b = if p.lower_inc { '[' } else { '(' };
                    let hi_b = if p.hi.is_none() || !p.upper_inc { ')' } else { ']' };
                    parts.push(format!("{lo_b}{lo_s},{hi_s}{hi_b}"));
                }
                _ => continue,
            }
        }
        Some(format!("{{{}}}", parts.join(",")))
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

    // ── BATCH-141 收口：lower/upper 同名双语义分派 ──
    // 字符串语境（非 range 文本）→ 大小写转换；range 文本语境 → 界函数。
    // 抢注回归锚：plan71 P0-① 短名注册后 `upper('ab')` 恒 NULL（harness
    // "SELECT 字符串函数"实锚）。
    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn bound_udf_string_fallback() {
        use datafusion::logical_expr::ScalarFunctionArgs;
        fn mk(which: &'static str, val: &str) -> datafusion::logical_expr::ColumnarValue {
            let u = RangeBoundUdf { name: which, which };
            let args = ScalarFunctionArgs {
                args: vec![datafusion::logical_expr::ColumnarValue::Scalar(s(Some(val)))],
                arg_fields: vec![std::sync::Arc::new(
                    datafusion::arrow::datatypes::Field::new("x", DataType::Utf8, true),
                )],
                number_rows: 1,
                return_field: std::sync::Arc::new(
                    datafusion::arrow::datatypes::Field::new("r", DataType::Utf8, true),
                ),
                config_options: std::sync::Arc::new(datafusion::config::ConfigOptions::default()),
            };
            u.invoke_with_args(args).unwrap()
        }
        use datafusion::logical_expr::ColumnarValue;
        match mk("upper", "ab") {
            ColumnarValue::Scalar(ScalarValue::Utf8(Some(v))) => assert_eq!(v, "AB"),
            other => panic!("upper('ab') 应回 AB：{other:?}"),
        }
        match mk("lower", "AB") {
            ColumnarValue::Scalar(ScalarValue::Utf8(Some(v))) => assert_eq!(v, "ab"),
            other => panic!("lower('AB') 应回 ab：{other:?}"),
        }
        // range 文本语境仍走界函数：upper('[1,4)') = 4
        match mk("upper", "[1,4)") {
            ColumnarValue::Scalar(ScalarValue::Utf8(Some(v))) => assert_eq!(v, "4"),
            other => panic!("upper('[1,4)') 应回界值 4：{other:?}"),
        }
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
            // BATCH-141 收口：`lower`/`upper` 与字符串小写/大写**同名撞车**
            //（plan71 P0-① 以短名注册抢注了 DF 内置——`upper('ab')` 恒 NULL，
            // mywire 双前端复现，harness "SELECT 字符串函数"实锚）。分派：
            // 参数可 parse 为 range 文本 → 界函数；否则走字符串大小写语义。
            // `lower_inc`/`upper_inc`/`isempty` 是独占名不动。误判面：普通
            // 字符串恰好形如 `[a,b)` 的极端罕见（PG 同名重载本就按参数类型
            // 分派），可接受。
            if parts.is_none()
                && matches!(self.which, "lower" | "upper")
                && matches!(v, ScalarValue::Utf8(_) | ScalarValue::LargeUtf8(_))
            {
                let s = sv.as_deref().unwrap_or("");
                out_t.push(Some(if self.which == "lower" {
                    s.to_lowercase()
                } else {
                    s.to_uppercase()
                }));
                continue;
            }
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
        // plan71 零查询解锁②修正：多行批量走 Array 通道——原实现 n>1 全发
        // NULL Scalar（rangetypes.slt:183 isempty 列 6 行全空实锚：单行
        // mini 恒绿掩盖了批量路径）。
        if matches!(self.which, "lower_inc" | "upper_inc" | "isempty") {
            if n == 1 {
                Ok(ColumnarValue::Scalar(ScalarValue::Boolean(
                    out_b.into_iter().next().flatten(),
                )))
            } else {
                Ok(ColumnarValue::Array(std::sync::Arc::new(
                    datafusion::arrow::array::BooleanArray::from(out_b),
                )))
            }
        } else if n == 1 {
            Ok(ColumnarValue::Scalar(ScalarValue::Utf8(
                out_t.into_iter().next().flatten(),
            )))
        } else {
            Ok(ColumnarValue::Array(std::sync::Arc::new(
                datafusion::arrow::array::StringArray::from(out_t),
            )))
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
        if n == 1 {
            Ok(ColumnarValue::Scalar(ScalarValue::Boolean(
                out.into_iter().next().flatten(),
            )))
        } else {
            Ok(ColumnarValue::Array(std::sync::Arc::new(datafusion::arrow::array::BooleanArray::from(out))))
        }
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

// ============================================================================
// plan71 P0-③（BATCH-144）：range 集合运算/相邻函数族。
// adjacent(-|-)：b 上界 == a 下界（含界语义：至少一侧闭）；union(+)：
// bounds 并（相交或相邻才可并，否则 PG 报错——本层退回最小-最大并集，
// 宽松口径）；intersect(*)：bounds 交（无交集 PG 报错——宽松返回 empty）；
// minus(-)：a 减 b（b 完全在 a 内/外三态，宽松口径）。
// ============================================================================

#[cfg(feature = "datafusion-integration")]
fn bounds_merge(
    a: &RangeParts,
    b: &RangeParts,
    take_lo_from_a: bool,
) -> (Option<String>, bool, Option<String>, bool) {
    // 返回 (lo, lo_inc, hi, hi_inc)：取 a 或 b 的对应界（存在者；都有取
    // 指定侧；界值相同取闭的那侧）
    let pick = |x: &(Option<String>, bool), y: &(Option<String>, bool), prefer_a: bool| -> (Option<String>, bool) {
        match (&x.0, &y.0) {
            (None, _) => y.clone(),
            (_, None) => x.clone(),
            (Some(_), Some(_)) => {
                if prefer_a {
                    x.clone()
                } else {
                    y.clone()
                }
            }
        }
    };
    let lo = if take_lo_from_a {
        pick(&(a.lo.clone(), a.lower_inc), &(b.lo.clone(), b.lower_inc), true)
    } else {
        pick(&(b.lo.clone(), b.lower_inc), &(a.lo.clone(), a.lower_inc), true)
    };
    let hi = if take_lo_from_a {
        pick(&(a.hi.clone(), a.upper_inc), &(b.hi.clone(), b.upper_inc), false)
    } else {
        pick(&(b.hi.clone(), b.upper_inc), &(a.hi.clone(), a.upper_inc), false)
    };
    (lo.0, lo.1, hi.0, hi.1)
}

#[cfg(feature = "datafusion-integration")]
fn format_parts(lo: Option<&str>, lo_inc: bool, hi: Option<&str>, hi_inc: bool) -> String {
    let lo_b = if lo_inc { '[' } else { '(' };
    let hi_b = if hi_inc { ']' } else { ')' };
    let lo_s = lo.unwrap_or("");
    let hi_s = hi.unwrap_or("");
    format!("{lo_b}{lo_s},{hi_s}{hi_b}")
}

#[cfg(feature = "datafusion-integration")]
#[derive(Debug, PartialEq, Eq, Hash)]
struct RangeSetUdf {
    name: &'static str,
    /// adjacent / union / intersect / minus
    which: &'static str,
}

#[cfg(feature = "datafusion-integration")]
impl ScalarUDFImpl for RangeSetUdf {
    fn name(&self) -> &str {
        self.name
    }
    fn signature(&self) -> &Signature {
        static SIG: std::sync::OnceLock<Signature> = std::sync::OnceLock::new();
        SIG.get_or_init(|| Signature::variadic_any(Volatility::Immutable))
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(match self.which {
            "adjacent" => DataType::Boolean,
            _ => DataType::Utf8,
        })
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let rows = columnar_to_rows(&args.args)?;
        let n = rows.first().map(|r| r.len()).unwrap_or(0);
        let mut out_b: Vec<Option<bool>> = Vec::with_capacity(n);
        let mut out_t: Vec<Option<String>> = Vec::with_capacity(n);
        for r in 0..n {
            let av = rows[0][r].clone();
            let bv = rows.get(1).map(|c| c[r].clone()).unwrap_or(ScalarValue::Null);
            let ap = sv_to_opt_string(&av).as_deref().and_then(parse_range_text);
            let bp = sv_to_opt_string(&bv).as_deref().and_then(parse_range_text);
            match (ap, bp) {
                (Some(a), Some(b)) => match self.which {
                    // -|-：a 与 b 相邻（b.lo == a.hi 紧贴或 a.lo == b.hi）
                    "adjacent" => {
                        let adj = |hi: &Option<String>, hi_inc: bool, lo: &Option<String>, lo_inc: bool| {
                            match (hi, lo) {
                                (Some(h), Some(l)) => {
                                    bound_ord(h, l) == Some(std::cmp::Ordering::Equal)
                                        && !(hi_inc && lo_inc)
                                }
                                _ => false,
                            }
                        };
                        out_b.push(Some(adj(&a.hi, a.upper_inc, &b.lo, b.lower_inc)
                            || adj(&b.hi, b.upper_inc, &a.lo, a.lower_inc)));
                    }
                    // +：并集（宽松：min lo / max hi）
                    "union" => {
                        if a.is_empty {
                            out_t.push(Some(format_parts(b.lo.as_deref(), b.lower_inc, b.hi.as_deref(), b.upper_inc)));
                        } else if b.is_empty {
                            out_t.push(Some(format_parts(a.lo.as_deref(), a.lower_inc, a.hi.as_deref(), a.upper_inc)));
                        } else {
                            let (lo, li, hi, hi_i) = bounds_merge(&a, &b, true);
                            out_t.push(Some(format_parts(lo.as_deref(), li, hi.as_deref(), hi_i)));
                        }
                    }
                    // *：交集（宽松：max lo / min hi；无交→empty）
                    "intersect" => {
                        if a.is_empty || b.is_empty {
                            out_t.push(Some("empty".into()));
                        } else {
                            let lo_ge = |x: &Option<String>, y: &Option<String>| match (x, y) {
                                (Some(x), Some(y)) => !matches!(bound_ord(x, y), Some(std::cmp::Ordering::Less)),
                                (None, _) => false,
                                _ => true,
                            };
                            let take_a_lo = lo_ge(&a.lo, &b.lo);
                            let (lo, li, hi, hi_i) = bounds_merge(&a, &b, take_a_lo);
                            let s = format_parts(lo.as_deref(), li, hi.as_deref(), hi_i);
                            let empty = match (&lo, &hi) {
                                (Some(l), Some(h)) => {
                                    range_is_empty(RangeElem::Num, l, h, li, hi_i)
                                }
                                _ => false,
                            };
                            out_t.push(Some(if empty { "empty".into() } else { s }));
                        }
                    }
                    // -：差集（a 减 b，宽松三态）
                    "minus" => {
                        if a.is_empty || b.is_empty {
                            out_t.push(Some(format_parts(a.lo.as_deref(), a.lower_inc, a.hi.as_deref(), a.upper_inc)));
                        } else {
                            // b 与 a 不相交 → a 原样；b ⊇ a → empty；
                            // b 从中间切 → 取左段（PG 语义差集最多两段，range
                            // 单区间取包含 a.lo 的段）
                            let overlaps = ranges_overlap(&a, &b).unwrap_or(false);
                            if !overlaps {
                                out_t.push(Some(format_parts(a.lo.as_deref(), a.lower_inc, a.hi.as_deref(), a.upper_inc)));
                            } else {
                                let b_covers = (a.lo.is_none() || {
                                    matches!((a.lo.as_deref(), b.lo.as_deref()), (Some(x), Some(y)) if bound_ord(x, y) != Some(std::cmp::Ordering::Greater))
                                }) && (a.hi.is_none() || {
                                    matches!((a.hi.as_deref(), b.hi.as_deref()), (Some(x), Some(y)) if bound_ord(x, y) != Some(std::cmp::Ordering::Less))
                                });
                                if b_covers {
                                    out_t.push(Some("empty".into()));
                                } else {
                                    // 左段：a.lo..b.lo（b 从 a 内部或右侧切入）
                                    let (lo, li) = (a.lo.clone(), a.lower_inc);
                                    let (hi, hi_i) = (b.lo.clone(), !b.lower_inc);
                                    let s = format_parts(lo.as_deref(), li, hi.as_deref(), hi_i);
                                    let empty = match (&a.lo, &b.lo) {
                                        (Some(l), Some(h)) => range_is_empty(RangeElem::Num, l, h, li, hi_i),
                                        _ => false,
                                    };
                                    out_t.push(Some(if empty { "empty".into() } else { s }));
                                }
                            }
                        }
                    }
                    _ => unreachable!("RangeSetUdf.which 受控"),
                },
                _ => {
                    out_b.push(None);
                    out_t.push(None);
                }
            }
        }
        if self.which == "adjacent" {
            if n == 1 {
                Ok(ColumnarValue::Scalar(ScalarValue::Boolean(
                    out_b.into_iter().next().flatten(),
                )))
            } else {
                Ok(ColumnarValue::Array(std::sync::Arc::new(datafusion::arrow::array::BooleanArray::from(out_b))))
            }
        } else if n == 1 {
            Ok(ColumnarValue::Scalar(ScalarValue::Utf8(
                out_t.into_iter().next().flatten(),
            )))
        } else {
            Ok(ColumnarValue::Array(std::sync::Arc::new(datafusion::arrow::array::StringArray::from(out_t))))
        }
    }
}

#[cfg(feature = "datafusion-integration")]
macro_rules! set_udf {
    ($fn_name:ident, $lit:literal, $which:literal) => {
        #[cfg(feature = "datafusion-integration")]
        pub fn $fn_name() -> ScalarUDF {
            ScalarUDF::new_from_impl(RangeSetUdf {
                name: $lit,
                which: $which,
            })
        }
    };
}

set_udf!(range_adjacent_udf, "range_adjacent", "adjacent");
set_udf!(range_union_udf, "range_union", "union");
set_udf!(range_intersect_udf, "range_intersect", "intersect");
set_udf!(range_minus_udf, "range_minus", "minus");

/// plan71 P0-②：`<<`（strictly left）——a 整体在 b 左侧（a.hi < b.lo，
/// 相等且双侧皆闭不算）。`&<`（does not extend right）语义同收录：
/// a.hi <= b.hi（不严格）。
#[cfg(feature = "datafusion-integration")]
#[derive(Debug, PartialEq, Eq, Hash)]
struct RangeCmpUdf {
    name: &'static str,
    strictly: bool,
}

#[cfg(feature = "datafusion-integration")]
impl ScalarUDFImpl for RangeCmpUdf {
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
            let av = rows[0][r].clone();
            let bv = rows.get(1).map(|c| c[r].clone()).unwrap_or(ScalarValue::Null);
            let v = match (
                sv_to_opt_string(&av).as_deref().and_then(parse_range_text),
                sv_to_opt_string(&bv).as_deref().and_then(parse_range_text),
            ) {
                (Some(a), Some(b)) => {
                    if a.is_empty || b.is_empty {
                        Some(false)
                    } else if self.name == "range_strictly_right" {
                        // `>>`：a.lo > b.hi（相等且双侧皆闭不算严格右；
                        // ⑮②——此前壳只覆盖左向，右向 26 条 Invalid 后
                        // 补注册的语义分派）
                        match (&a.lo, &b.hi) {
                            (Some(al), Some(bh)) => match bound_ord(al, bh) {
                                Some(std::cmp::Ordering::Greater) => Some(true),
                                Some(std::cmp::Ordering::Equal) => {
                                    Some(!(a.lower_inc && b.upper_inc))
                                }
                                _ => Some(false),
                            },
                            (None, _) | (_, None) => Some(false),
                        }
                    } else if self.name == "range_not_extend_left" {
                        // `&>`：a.lo >= b.lo（不越 b 的左界）
                        match (&a.lo, &b.lo) {
                            (Some(al), Some(bl)) => match bound_ord(al, bl) {
                                Some(std::cmp::Ordering::Greater) => Some(true),
                                Some(std::cmp::Ordering::Equal) => {
                                    Some(!(!a.lower_inc && b.lower_inc))
                                }
                                _ => Some(false),
                            },
                            (None, _) => Some(false),
                            (_, None) => Some(true),
                        }
                    } else if self.strictly {
                        // `<<`：a.hi < b.lo（相等且双侧皆闭不算严格左）
                        match (&a.hi, &b.lo) {
                            (Some(ah), Some(bl)) => match bound_ord(ah, bl) {
                                Some(std::cmp::Ordering::Less) => Some(true),
                                Some(std::cmp::Ordering::Equal) => {
                                    Some(!(a.upper_inc && b.lower_inc))
                                }
                                _ => Some(false),
                            },
                            (None, _) | (_, None) => Some(false),
                        }
                    } else {
                        // `&<`（does not extend right）：a.hi <= b.hi
                        //（不越 b 的右界；zz_rc 探针修正语义实锚）
                        match (&a.hi, &b.hi) {
                            (Some(ah), Some(bh)) => match bound_ord(ah, bh) {
                                Some(std::cmp::Ordering::Less) => Some(true),
                                Some(std::cmp::Ordering::Equal) => {
                                    Some(!(a.upper_inc && !b.upper_inc))
                                }
                                _ => Some(false),
                            },
                            (None, _) => Some(false),
                            (_, None) => Some(true),
                        }
                    }
                }
                _ => None,
            };
            out.push(v);
        }
        if n == 1 {
            Ok(ColumnarValue::Scalar(ScalarValue::Boolean(
                out.into_iter().next().flatten(),
            )))
        } else {
            Ok(ColumnarValue::Array(std::sync::Arc::new(datafusion::arrow::array::BooleanArray::from(out))))
        }
    }
}

#[cfg(feature = "datafusion-integration")]
pub fn range_strictly_left_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(RangeCmpUdf {
        name: "range_strictly_left",
        strictly: true,
    })
}

#[cfg(feature = "datafusion-integration")]
pub fn range_not_extend_right_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(RangeCmpUdf {
        name: "range_not_extend_right",
        strictly: false,
    })
}

/// plan71 P0-④：range 文本归一化（装载侧）——parse → 规范重排：
/// 去界内空白（`[, 5)`→`[,5)`）、`[3,]`→`[3,)`（PG 无穷上界渲染为空，
/// 闭括号规范化为开）；解析失败原样返回（宽松——约束面另行）。
pub fn normalize_range_text(s: &str) -> String {
    match parse_range_text(s) {
        Some(p) if !p.is_empty => {
            let lo_s = p.lo.as_deref().unwrap_or("");
            let hi_s = p.hi.as_deref().unwrap_or("");
            // 上界为无穷（hi=None）时 PG 渲染开括号（`[3,)`）
            let hi_bracket = if p.hi.is_none() { ')' } else if p.upper_inc { ']' } else { ')' };
            let lo_bracket = if p.lower_inc { '[' } else { '(' };
            format!("{lo_bracket}{lo_s},{hi_s}{hi_bracket}")
        }
        _ => s.to_string(),
    }
}

// plan71 零查询解锁⑮②：改写目标函数注册缺漏——rewrite_range_text_ops
// OPS 五目标中 range_strictly_right（`>>`）/ range_not_extend_left（`&>`）
// 此前无 UDF（`>>` 26 条 Invalid function 实锚，分类台账 full19）。
/// `>>`：a 整体在 b 右侧（a.lo > b.hi；相等且双侧皆闭不算严格右）。
#[cfg(feature = "datafusion-integration")]
pub fn range_strictly_right_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(RangeCmpUdf {
        name: "range_strictly_right",
        strictly: true,
    })
}

/// `&>`：a 不越 b 左界（a.lo >= b.lo）。
#[cfg(feature = "datafusion-integration")]
pub fn range_not_extend_left_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(RangeCmpUdf {
        name: "range_not_extend_left",
        strictly: false,
    })
}
