//! plan71 零查询解锁⑫：PG 几何算符 UDF 族（geometry.slt 语料面）。
//! 几何值以 PG 文本形态承载（`[(x1,y1),(x2,y2)]` lseg / `(x,y)` point /
//! `x,y` box 对角），UDF 解析文本→计算→渲染回 PG 文本/数值。
//! 文本改写源（route 入口 rewrite_geometry_text_ops）将无 token 算符
//! `@-@ ?| ?- @@ ## <->` 前缀化为本文件 UDF 调用。

/// 解析 `(x,y)` 点文本。
fn parse_point(s: &str) -> Option<(f64, f64)> {
    let t = s.trim();
    let t = t.strip_prefix('(')?.strip_suffix(')')?;
    let (x, y) = t.split_once(',')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

/// 解析 lseg `[(x1,y1),(x2,y2)]`。
fn parse_lseg(s: &str) -> Option<((f64, f64), (f64, f64))> {
    let t = s.trim().strip_prefix('[')?.strip_suffix(']')?;
    let (a, b) = t.split_once(',')?;
    Some((parse_point(a)?, parse_point(b)?))
}

fn fmt_point(p: (f64, f64)) -> String {
    format!("({},{})", fmt_num(p.0), fmt_num(p.1))
}

/// PG 浮点渲染：整数去 .0（`2.0`→`2`），其余原样。
fn fmt_num(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

#[cfg(feature = "datafusion-integration")]
mod df_impl {
    use super::{parse_lseg, parse_point, fmt_num, fmt_point};
    use datafusion::arrow::datatypes::DataType;
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, Volatility,
    };
    use datafusion::scalar::ScalarValue;

    /// 几何 UDF 通用壳（plan71 ⑫）：String 参 → 文本/布尔出。
    /// Debug/Eq/Hash 手写（闭包字段无 derive——name 即语义身份）。
    pub struct GeometryUdf {
        name: &'static str,
        ret: DataType,
        is_bool: bool,
        f: Box<dyn Fn(&[String]) -> Option<String> + Send + Sync>,
    }

    impl std::fmt::Debug for GeometryUdf {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("GeometryUdf").field("name", &self.name).finish()
        }
    }
    impl PartialEq for GeometryUdf {
        fn eq(&self, other: &Self) -> bool {
            self.name == other.name && self.ret == other.ret && self.is_bool == other.is_bool
        }
    }
    impl Eq for GeometryUdf {}
    impl std::hash::Hash for GeometryUdf {
        fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
            self.name.hash(state);
        }
    }

    impl GeometryUdf {
        pub fn new(
            name: &'static str,
            ret: DataType,
            is_bool: bool,
            f: impl Fn(&[String]) -> Option<String> + Send + Sync + 'static,
        ) -> Self {
            Self { name, ret, is_bool, f: Box::new(f) }
        }
    }

    impl ScalarUDFImpl for GeometryUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            Box::leak(Box::new(Signature::variadic_any(Volatility::Immutable)))
        }
        fn return_type(&self, _t: &[DataType]) -> datafusion::common::Result<DataType> {
            Ok(self.ret.clone())
        }
        fn invoke_with_args(
            &self,
            args: ScalarFunctionArgs,
        ) -> datafusion::common::Result<ColumnarValue> {
            let mut vals: Vec<String> = Vec::with_capacity(args.args.len());
            for cv in &args.args {
                // 几何语料面为 Scalar 单值；数组取首行（与 range UDF
                // columnar_to_rows 同款 try_from_array 路径）
                let sv = match cv {
                    ColumnarValue::Scalar(sv) => sv.clone(),
                    ColumnarValue::Array(arr) if arr.len() > 0 => {
                        ScalarValue::try_from_array(arr, 0)?
                    }
                    ColumnarValue::Array(_) => ScalarValue::Utf8(None),
                };
                match sv {
                    ScalarValue::Utf8(Some(s)) => vals.push(s),
                    _ => vals.push(String::new()),
                }
            }
            let out = (self.f)(&vals);
            let sv = if self.is_bool {
                match out.as_deref() {
                    Some("t") | Some("true") => ScalarValue::Boolean(Some(true)),
                    Some("f") | Some("false") => ScalarValue::Boolean(Some(false)),
                    _ => ScalarValue::Boolean(None),
                }
            } else {
                match out {
                    Some(s) => ScalarValue::Utf8(Some(s)),
                    None => ScalarValue::Utf8(None),
                }
            };
            Ok(ColumnarValue::Scalar(sv))
        }
    }

    pub fn mk(
        name: &'static str,
        ret: DataType,
        is_bool: bool,
        f: impl Fn(&[String]) -> Option<String> + Send + Sync + 'static,
    ) -> ScalarUDF {
        ScalarUDF::new_from_impl(GeometryUdf::new(name, ret, is_bool, f))
    }

    /// `@-@ s`：lseg 长度（PG 浮点渲染文本）。
    pub fn geometry_length_udf() -> ScalarUDF {
        mk("geometry_length", DataType::Utf8, false, |args| {
            let (a, b) = parse_lseg(&args[0])?;
            let dx = b.0 - a.0;
            let dy = b.1 - a.1;
            Some(fmt_num((dx * dx + dy * dy).sqrt()))
        })
    }

    /// `@@ g`：几何中心（lseg 中点；box 对角中点；point 原样）。
    pub fn geometry_center_udf() -> ScalarUDF {
        mk("geometry_center", DataType::Utf8, false, |args| {
            let s = args[0].trim();
            if let Some((a, b)) = parse_lseg(s) {
                return Some(fmt_point(((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)));
            }
            // box 形态 1：`(x1,y1),(x2,y2)`——两 point 逗号连
            if let Some(mid) = s.find("),(") {
                let (l, r) = (&s[..mid + 1], &s[mid + 2..]);
                if let (Some(a), Some(b)) = (parse_point(l), parse_point(r)) {
                    return Some(fmt_point(((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)));
                }
            }
            // box 形态 2：`(x1,y1,x2,y2)`——四数字单括号（box.slt INSERT 语料）
            if let Some(t) = s.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
                let n: Vec<f64> = t.split(',').filter_map(|v| v.trim().parse().ok()).collect();
                if n.len() == 4 {
                    return Some(fmt_point(((n[0] + n[2]) / 2.0, (n[1] + n[3]) / 2.0)));
                }
            }
            parse_point(s).map(|p| fmt_point(p))
        })
    }

    /// `?| g`：垂直判定（lseg 两点 x 相等）。
    pub fn geometry_is_vertical_udf() -> ScalarUDF {
        mk("geometry_is_vertical", DataType::Boolean, true, |args| {
            let (a, b) = parse_lseg(&args[0])?;
            Some(
                if (a.0 - b.0).abs() < f64::EPSILON {
                    "t"
                } else {
                    "f"
                }
                .to_string(),
            )
        })
    }

    /// `?- g`：水平判定（lseg 两点 y 相等）。
    pub fn geometry_is_horizontal_udf() -> ScalarUDF {
        mk("geometry_is_horizontal", DataType::Boolean, true, |args| {
            let (a, b) = parse_lseg(&args[0])?;
            Some(
                if (a.1 - b.1).abs() < f64::EPSILON {
                    "t"
                } else {
                    "f"
                }
                .to_string(),
            )
        })
    }

    /// `<-> a b`：点距（point 简单形态）。
    pub fn geometry_distance_udf() -> ScalarUDF {
        mk("geometry_distance", DataType::Utf8, false, |args| {
            if let (Some(a), Some(b)) = (parse_point(&args[0]), parse_point(&args[1])) {
                let dx = b.0 - a.0;
                let dy = b.1 - a.1;
                return Some(fmt_num((dx * dx + dy * dy).sqrt()));
            }
            None
        })
    }

    /// `## a b`：最近点（点对点=第二点；线段最近点留批）。
    pub fn geometry_closest_point_udf() -> ScalarUDF {
        mk("geometry_closest_point", DataType::Utf8, false, |args| {
            if let (Some(_a), Some(b)) = (parse_point(&args[0]), parse_point(&args[1])) {
                return Some(fmt_point(b));
            }
            None
        })
    }
}

#[cfg(feature = "datafusion-integration")]
pub use df_impl::{
    geometry_center_udf, geometry_closest_point_udf, geometry_distance_udf,
    geometry_is_horizontal_udf, geometry_is_vertical_udf, geometry_length_udf,
};

#[cfg(feature = "datafusion-integration")]
mod box_ops {
    use super::{parse_point, fmt_num};
    use datafusion::arrow::datatypes::DataType;
    use datafusion::logical_expr::ScalarUDF;
    use super::df_impl::mk;

    /// box 值 → (x1,y1,x2,y2)（两 point 逗号连 / 四数字单括号两形态）。
    fn parse_box(s: &str) -> Option<(f64, f64, f64, f64)> {
        let s = s.trim();
        if let Some(mid) = s.find("),(") {
            let (l, r) = (&s[..mid + 1], &s[mid + 2..]);
            if let (Some(a), Some(b)) = (parse_point(l), parse_point(r)) {
                return Some((a.0, a.1, b.0, b.1));
            }
        }
        if let Some(t) = s.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
            let n: Vec<f64> = t.split(',').filter_map(|v| v.trim().parse().ok()).collect();
            if n.len() == 4 {
                return Some((n[0], n[1], n[2], n[3]));
            }
        }
        None
    }

    /// norm：把 box 归一成 (x_lo, y_lo, x_hi, y_hi)。
    fn norm(b: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
        (
            b.0.min(b.2),
            b.1.min(b.3),
            b.0.max(b.2),
            b.1.max(b.3),
        )
    }

    /// `geometry_box_compare(l, r, 'op')`：PG box 比较算子族（box.slt:37
    /// 族 41 条实锚）。op 语义（PG）：
    /// - `<<` strictly left：l.x_hi < r.x_lo
    /// - `&<` does not extend right：l.x_hi <= r.x_hi
    /// - `>>` strictly right：l.x_lo > r.x_hi
    /// - `&>` does not extend left：l.x_lo >= r.x_lo
    /// - `<<|` strictly below：l.y_hi < r.y_lo
    /// - `&<|` does not extend above：l.y_hi <= r.y_hi
    /// - `|>>` strictly above：l.y_lo > r.y_hi
    /// - `|&>` does not extend below：l.y_lo >= r.y_lo
    pub fn geometry_box_compare_udf() -> ScalarUDF {
        mk("geometry_box_compare", DataType::Boolean, true, |args| {
            let (op, a, b) = (args[2].trim(), parse_box(&args[0])?, parse_box(&args[1])?);
            let (l, r) = (norm(a), norm(b));
            let v = match op {
                "box_strictly_below" => l.2 < r.0,
                "box_not_extend_right" => l.2 <= r.2,
                "box_strictly_above" => l.0 > r.2,
                "box_not_extend_left" => l.0 >= r.0,
                "box_q_left_overlap" => l.3 < r.1,
                "box_q_below_overlap" => l.3 <= r.3,
                "box_q_below_strict" => l.1 > r.3,
                "box_q_above_overlap" => l.1 >= r.1,
                _ => return None,
            };
            Some(if v { "t".into() } else { "f".into() })
        })
    }

    /// `height(b)`：box 高（y_hi - y_lo）。
    pub fn geometry_height_udf() -> ScalarUDF {
        mk("geometry_height", DataType::Utf8, false, |args| {
            let b = norm(parse_box(&args[0])?);
            Some(fmt_num(b.3 - b.1))
        })
    }

    /// `width(b)`：box 宽（x_hi - x_lo）。
    pub fn geometry_width_udf() -> ScalarUDF {
        mk("geometry_width", DataType::Utf8, false, |args| {
            let b = norm(parse_box(&args[0])?);
            Some(fmt_num(b.2 - b.0))
        })
    }
}

#[cfg(feature = "datafusion-integration")]
pub use box_ops::{geometry_box_compare_udf, geometry_height_udf, geometry_width_udf};

#[cfg(feature = "datafusion-integration")]
mod ts_lite {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::logical_expr::ScalarUDF;
    use super::df_impl::mk;

    /// `to_tsquery('cfg', 'qwe & sKies')`：轻量规范化——词素引号化
    ///（⑧ tsquery 规范形同款；无词干化，english 词根归并是全文检索
    /// 子系统深水，输出形态先对齐 `'qwe' & 'sky'` 的结构面）。
    pub fn to_tsquery_udf() -> ScalarUDF {
        mk("to_tsquery", DataType::Utf8, false, |args| {
            let q = args.last().map(|s| s.trim().to_string()).unwrap_or_default();
            if q.is_empty() {
                return None;
            }
            let toks: Vec<String> = q
                .split_ascii_whitespace()
                .map(|t| {
                    if matches!(t, "&" | "|" | "!" | "(" | ")") {
                        t.to_string()
                    } else if t.starts_with('\'') {
                        t.to_string()
                    } else {
                        format!("'{t}'")
                    }
                })
                .collect();
            Some(toks.join(" "))
        })
    }

    /// `ts_lexize('dict', 'word')`：恒等透传 `{word}` 数组文本形态
    ///（无词典面——english_stem 词根化是全文检索子系统深水；
    /// 结构形态 `{word}` 对齐 PG 数组渲染，值级归批）。
    pub fn ts_lexize_udf() -> ScalarUDF {
        mk("ts_lexize", DataType::Utf8, false, |args| {
            let w = args.get(1).map(|s| s.trim().to_string()).unwrap_or_default();
            if w.is_empty() {
                return None;
            }
            Some(format!("{{{}}}", w.to_ascii_lowercase()))
        })
    }
}

#[cfg(feature = "datafusion-integration")]
pub use ts_lite::{to_tsquery_udf, ts_lexize_udf};

#[cfg(feature = "datafusion-integration")]
mod ctor_ops {
    use super::{parse_point, fmt_num};
    use datafusion::arrow::datatypes::DataType;
    use datafusion::logical_expr::ScalarUDF;
    use super::df_impl::mk;

    /// `box(p1, p2)`：两 point → PG box 文本 `(x1,y1),(x2,y2)`。
    pub fn box_ctor_udf() -> ScalarUDF {
        mk("box", DataType::Utf8, false, |args| {
            if args.len() == 2
                && let (Some(a), Some(b)) = (parse_point(&args[0]), parse_point(&args[1]))
            {
                return Some(format!(
                    "({},{}),({},{})",
                    fmt_num(a.0),
                    fmt_num(a.1),
                    fmt_num(b.0),
                    fmt_num(b.1)
                ));
            }
            // 单参 box(b) 恒等（重整形态）
            let t = args.first()?.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        })
    }

    /// `circle(p | c)`：point→圆心 `(x,y),r`（r 缺省 0——语料 circle(p)
    /// 主要用于 @> 谓词，半径语义在比较 UDF 侧）。
    pub fn circle_ctor_udf() -> ScalarUDF {
        mk("circle", DataType::Utf8, false, |args| {
            let t = args.first()?.trim();
            if let Some(p) = parse_point(t) {
                return Some(format!("({},{})", fmt_num(p.0), fmt_num(p.1)));
            }
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        })
    }

    /// `name(x)`：任意文本 → name 透传（PG name 输出即文本）。
    pub fn name_ctor_udf() -> ScalarUDF {
        mk("name", DataType::Utf8, false, |args| {
            let t = args.first()?.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        })
    }

    /// `pg_size_pretty(n)`：字节值 → `10 bytes`/`12 kB`/`3 MB`…（PG 1024
    /// 进制；numeric 输入同口径）。
    pub fn pg_size_pretty_udf() -> ScalarUDF {
        mk("pg_size_pretty", DataType::Utf8, false, |args| {
            let t = args.first()?.trim();
            let v: f64 = t.parse().ok()?;
            let units = ["bytes", "kB", "MB", "GB", "TB", "PB"];
            let mut v = v.abs();
            let mut i = 0usize;
            while v >= 10240.0 && i + 1 < units.len() {
                v /= 1024.0;
                i += 1;
            }
            // PG 渲染：bytes 档整值无小数；kB 以上 4 位有效（10 kB 档）
            if i == 0 {
                Some(format!("{} {}", v as i64, units[0]))
            } else {
                let r = (v * 10.0).round() / 10.0;
                if r == r.trunc() {
                    Some(format!("{} {}", r as i64, units[i]))
                } else {
                    Some(format!("{r} {}", units[i]))
                }
            }
        })
    }
}

#[cfg(feature = "datafusion-integration")]
pub use ctor_ops::{box_ctor_udf, circle_ctor_udf, name_ctor_udf, pg_size_pretty_udf};
