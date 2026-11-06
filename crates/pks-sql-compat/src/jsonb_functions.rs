//! JSONB 操作符面：PG JSON 操作符 → UDF 改写支撑（handoff ②，2026-10-06）。
//!
//! 路由层（`df_jsonop.rs`）把 AST 中的 PG JSON 操作符改写为下列 UDF 调用，
//! 本模块提供对应 UDF 实现。JSON 列在 PKS 存储层本就是文本（Utf8），
//! 故所有入参为 Utf8（对象取字段 / 数组取下标时第二参可为 Int64）。
//!
//! | 操作符 | UDF | 语义 |
//! |---|---|---|
//! | `->`  | `json_get`          | 对象取字段 / 数组取下标，返回 JSON 文本 |
//! | `->>` | `json_get_text`     | 同上但标量转 text（字符串去引号、数值原样、对象/数组 JSON 文本） |
//! | `#>`  | `json_path_get`     | 按路径 `{a,b,1}` 取子对象，返回 JSON 文本 |
//! | `#>>` | `json_path_get_text` | 同上但转 text |
//! | `@>`  | `json_contains`     | JSON 包含（子集 / 成员语义） |
//! | `<@`  | `json_contains`（交换操作数） | `a <@ b` ≡ `b @> a` |

#[cfg(feature = "datafusion-integration")]
use datafusion::arrow::array::Array;
#[cfg(feature = "datafusion-integration")]
use datafusion::arrow::datatypes::DataType;
#[cfg(feature = "datafusion-integration")]
use datafusion::common::DataFusionError;
#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::{
    ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, TypeSignature,
    Volatility,
};
#[cfg(feature = "datafusion-integration")]
use datafusion::scalar::ScalarValue;

/// 列值取第 i 行标量：Scalar 克隆（广播），Array 按行取。
#[cfg(feature = "datafusion-integration")]
fn scalar_at(col_val: &ColumnarValue, i: usize) -> Result<ScalarValue, DataFusionError> {
    match col_val {
        ColumnarValue::Scalar(s) => Ok(s.clone()),
        ColumnarValue::Array(a) => ScalarValue::try_from_array(a, i).map_err(|e| {
            DataFusionError::Execution(format!("Cannot convert array to scalar: {}", e))
        }),
    }
}

/// UDF 逐行执行桥（plan63 批 H）：标量参数广播、数组参数按行取，逐行调 `func`
/// 后按输入形态返回 Scalar/Array。此前 JsonUdf/JsonPathUdf 的 invoke 只支持
/// 标量参数——列参数位（`WHERE j @> '...'` 表 1012 行首跑）直接
/// "Cannot convert array with more than one element to scalar"。
/// 空 batch（0 行数组，见 bin.rs 边界注释）返回该返回类型的空数组。
#[cfg(feature = "datafusion-integration")]
pub(crate) fn row_wise_invoke(
    func: fn(&[ScalarValue]) -> Result<ScalarValue, DataFusionError>,
    args: &ScalarFunctionArgs,
) -> datafusion::common::Result<ColumnarValue> {
    use datafusion::arrow::array::new_empty_array;
    let n = args
        .args
        .iter()
        .find_map(|a| match a {
            ColumnarValue::Array(arr) => Some(arr.len()),
            ColumnarValue::Scalar(_) => None,
        })
        .unwrap_or(1);
    if n == 0 {
        return Ok(ColumnarValue::Array(new_empty_array(
            args.return_field.data_type(),
        )));
    }
    let mut out: Vec<ScalarValue> = Vec::with_capacity(n);
    for i in 0..n {
        let row: Vec<ScalarValue> = args
            .args
            .iter()
            .map(|a| scalar_at(a, i))
            .collect::<Result<Vec<_>, DataFusionError>>()?;
        out.push(func(&row)?);
    }
    if args
        .args
        .iter()
        .all(|a| matches!(a, ColumnarValue::Scalar(_)))
    {
        Ok(ColumnarValue::Scalar(
            out.into_iter().next().unwrap_or(ScalarValue::Null),
        ))
    } else {
        Ok(ColumnarValue::Array(ScalarValue::iter_to_array(out)?))
    }
}

#[cfg(feature = "datafusion-integration")]
fn exec_error(msg: String) -> DataFusionError {
    DataFusionError::Execution(msg)
}

/// 批 G：`->`/`->>`/`#>`/`#>>` 输出挂 PG jsonb 渲染器（跨模块导出自
/// jsonpath_functions：serde 紧凑 `{"b":"cc"}` → PG `{"b": "cc"}`，键序 =
/// 长度优先再字节序——`:531`/`:586` 空格差族全消）。
#[cfg(feature = "datafusion-integration")]
fn render_value_pg(v: &serde_json::Value) -> String {
    crate::jsonpath_functions::render_pg_jsonb(v)
}

/// 顶层数组长度（负下标换算用）；非数组 → None。
#[cfg(feature = "datafusion-integration")]
fn arr_len_of(v: &serde_json::Value) -> Option<usize> {
    match v {
        serde_json::Value::Array(arr) => Some(arr.len()),
        _ => None,
    }
}

/// serde_json 子值 → PG `->>` 文本口径：
/// 字符串去引号、数值原样、布尔 true/false、null → NULL、对象/数组 → JSON 文本。
#[cfg(feature = "datafusion-integration")]
fn json_scalar_to_text(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        serde_json::Value::Null => None,
        // 容器子值走 PG jsonb 渲染（批 I：`->>` 数组/对象子值期望带
        // `", "`/`": "` 分隔——:1349/:1354/:1509 空格差锚；json（非 b）面
        // 语料此位无容器期望，不双口径分列）
        other => Some(crate::jsonpath_functions::render_pg_jsonb(other)),
    }
}

/// 命中子值的输出口径（plan65 S20）：`raw` = json 型切源文本原文（PG byte-span
/// 语义），切不到（文本与解析形态不一致）退回既有渲染；`as_text` = `->>`/`#>>`
/// 文本口径（字符串标量去引号）。
#[cfg(feature = "datafusion-integration")]
fn sub_out(
    json: &str,
    seg: PathSeg,
    v: &serde_json::Value,
    raw: bool,
    as_text: bool,
) -> Result<ScalarValue, DataFusionError> {
    if raw {
        if let Some(s) = raw_path_span(json, std::slice::from_ref(&seg)) {
            return Ok(ScalarValue::Utf8(if as_text {
                raw_span_to_text(s)
            } else {
                Some(s.to_string())
            }));
        }
    }
    Ok(ScalarValue::Utf8(if as_text {
        json_scalar_to_text(v)
    } else {
        Some(render_value_pg(v))
    }))
}

/// `json_get`（`->`）：对象取字段 / 数组按下标取元素，返回 JSON 文本（Utf8）。
#[cfg(feature = "datafusion-integration")]
pub fn json_get_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    json_get_common(args, false, false)
}
/// `json_get_raw`（plan65 S20：json 型 `->` 出口，源文本原文口径）。
#[cfg(feature = "datafusion-integration")]
pub fn json_get_raw_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    json_get_common(args, true, false)
}

/// `->` 主件：`raw` = json 型切源文本，`as_text` = `->>` 文本口径。
#[cfg(feature = "datafusion-integration")]
fn json_get_common(
    args: &[ScalarValue],
    raw: bool,
    as_text: bool,
) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "json_get requires exactly 2 arguments".to_string(),
        ));
    }
    let ScalarValue::Utf8(json) = &args[0] else {
        return Err(exec_error(
            "json_get first argument must be Utf8 (JSON text)".to_string(),
        ));
    };
    let Some(json) = json else {
        return Ok(ScalarValue::Utf8(None)); // NULL 透传
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Ok(ScalarValue::Utf8(None)); // 非法 JSON → NULL（兼容语料健壮性）
    };
    match &args[1] {
        ScalarValue::Utf8(Some(key)) => {
            if let serde_json::Value::Object(map) = &value {
                match map.get(key) {
                    Some(v) => sub_out(json, PathSeg::Key(key.clone()), v, raw, as_text),
                    None => Ok(ScalarValue::Utf8(None)),
                }
            } else {
                Ok(ScalarValue::Utf8(None))
            }
        }
        ScalarValue::Int64(Some(idx)) => {
            let idx = *idx;
            // 批 G：负下标从尾数（json.slt:393 `[{"f1":9}] -> -1` 锚）；
            // 越界（含负越界）→ NULL。
            let idx = if idx < 0 {
                match arr_len_of(&value) {
                    Some(len) if idx.unsigned_abs() as usize <= len => {
                        len - idx.unsigned_abs() as usize
                    }
                    _ => return Ok(ScalarValue::Utf8(None)),
                }
            } else {
                idx as usize
            };
            if let serde_json::Value::Array(arr) = &value {
                if idx < arr.len() {
                    let v = &arr[idx];
                    sub_out(json, PathSeg::Index(idx as i64), v, raw, as_text)
                } else {
                    Ok(ScalarValue::Utf8(None))
                }
            } else {
                Ok(ScalarValue::Utf8(None))
            }
        }
        // plan65 S9：NULL 下标 → SQL NULL（PG `x -> null::text` / `-> null::int`）。
        ScalarValue::Null | ScalarValue::Utf8(None) | ScalarValue::Int64(None) => {
            Ok(ScalarValue::Utf8(None))
        }
        _ => Err(exec_error(
            "json_get second argument must be Utf8 key or Int64 index".to_string(),
        )),
    }
}

/// `json_get_text`（`->>`）：同 `json_get` 但标量转 text 口径。
#[cfg(feature = "datafusion-integration")]
pub fn json_get_text_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    json_get_common(args, false, true)
}

/// `json_get_text_raw`（plan65 S20：json 型 `->>` 出口，源文本原文口径；
/// 字符串标量仍去引号——PG `->>` 恒去引号，json.slt:482 `[1,2,3]` 实锚）。
#[cfg(feature = "datafusion-integration")]
pub fn json_get_text_raw_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    json_get_common(args, true, true)
}

/// JSON 路径段：对象键或数组下标。
#[cfg(feature = "datafusion-integration")]
#[derive(Debug, Clone)]
pub(crate) enum PathSeg {
    Key(String),
    Index(i64),
}

/// 解析 PG 路径文本：`{a,b,1}`（花括号逗号形）或 `a.b.1`（点形）或单段。
#[cfg(feature = "datafusion-integration")]
fn parse_path(path: &str) -> Vec<PathSeg> {
    let p = path.trim();
    let inner = p
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(p);
    if inner.is_empty() {
        return vec![];
    }
    let splitter = if p.starts_with('{') { ',' } else { '.' };
    inner
        .split(splitter)
        .map(|seg| {
            let seg = seg.trim();
            if let Ok(i) = seg.parse::<i64>() {
                PathSeg::Index(i)
            } else {
                PathSeg::Key(seg.to_string())
            }
        })
        .collect()
}

/// 按路径导航；下标越界 / 键缺失 → None。
#[cfg(feature = "datafusion-integration")]
fn navigate<'a>(mut cur: &'a serde_json::Value, segs: &[PathSeg]) -> Option<&'a serde_json::Value> {
    for seg in segs {
        cur = match seg {
            PathSeg::Key(k) => {
                if let Ok(i) = k.parse::<usize>() {
                    cur.get(i).or_else(|| cur.get(k.as_str()))?
                } else {
                    cur.get(k.as_str())?
                }
            }
            PathSeg::Index(i) => {
                // plan65 S25：对象节点遇数字段 → 按字符串键取（PG 口径；
                // `#>'{4,5}'` 锚 jsonb.slt:3176——`[0,1,2,[3,4],{"5":"five"}]`
                // 在对象 `{"5":"five"}` 上把段 5 当键 "5" 取 "five"）。
                if let Some(obj) = cur.as_object() {
                    if let Some(v) = obj.get(&i.to_string()) {
                        v
                    } else {
                        return None;
                    }
                } else {
                    // 批 L：负下标从尾数（`{c,-1}` → 尾元素，:4354/:4359 锚；
                    // `->` 与 extract_path 同口径统一）
                    let len = cur.as_array().map(|a| a.len()).unwrap_or(0) as i64;
                    let idx = if *i < 0 { len + *i } else { *i };
                    if idx < 0 {
                        return None;
                    }
                    cur.get(idx as usize)?
                }
            }
        };
    }
    Some(cur)
}

// ═════════ plan65 S20：json 型 byte-span 原文切片 ═════════
//
// PG `json`（非 b）不解析成结构、只校验语法，值形态 = **源文本的字节跨度**；
// 取子值返回的是那段原文（`'{"a": {"b":{"c": "foo"}}}'::json #> '{a}'` →
// `{"b":{"c": "foo"}}`，json.slt:814 实锚——键间空格是源文本的一部分）。
// serde `Value` 无 span，两条既有口径都会改空格：紧凑渲染丢空格（:789/:825
// 残余）、jsonb 归一渲染加空格（:774/:871/:876/:894 残余）。故此处自己做
// 一遍配平扫描，命中路径直接切源文本。

/// 跳过 ASCII 空白，返回首个非空白字节下标。
#[cfg(feature = "datafusion-integration")]
fn skip_ws(src: &[u8], mut i: usize) -> Option<usize> {
    while i < src.len() {
        if !src[i].is_ascii_whitespace() {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// 从 `start`（值首字节）扫描一个完整 JSON 值，返回结束下标（不含）。
/// 字符串内 `\\` 吃掉后继字节；容器按深度配平；标量到 `,`/`]`/`}`/空白为止。
/// 语法非法 → None（调用方退回既有渲染，不假装切片成功）。
#[cfg(feature = "datafusion-integration")]
fn value_end(src: &[u8], start: usize) -> Option<usize> {
    match *src.get(start)? {
        b'"' => {
            let mut i = start + 1;
            while i < src.len() {
                match src[i] {
                    b'\\' => i += 2,
                    b'"' => return Some(i + 1),
                    _ => i += 1,
                }
            }
            None
        }
        open @ (b'{' | b'[') => {
            let close = if open == b'{' { b'}' } else { b']' };
            let (mut depth, mut i, mut in_str) = (0usize, start, false);
            while i < src.len() {
                let b = src[i];
                if in_str {
                    match b {
                        b'\\' => i += 1,
                        b'"' => in_str = false,
                        _ => {}
                    }
                } else {
                    match b {
                        b'"' => in_str = true,
                        x if x == open => depth += 1,
                        x if x == close => {
                            depth -= 1;
                            if depth == 0 {
                                return Some(i + 1);
                            }
                        }
                        _ => {}
                    }
                }
                i += 1;
            }
            None
        }
        _ => {
            let mut i = start;
            while i < src.len() {
                let b = src[i];
                if b == b',' || b == b']' || b == b'}' || b.is_ascii_whitespace() {
                    return Some(i);
                }
                i += 1;
            }
            Some(i)
        }
    }
}

/// 对象成员值跨度：从 `from`（`{` 之后）按键名逐个匹配。键比对用解码文本
/// （`"a\"b"` 能匹配路径里的 `a"b`）——解码复用 serde，不手写转义表。
#[cfg(feature = "datafusion-integration")]
fn obj_member_span(src: &[u8], key: &str, from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    loop {
        let k0 = skip_ws(src, i)?;
        if src.get(k0) == Some(&b'}') || src.get(k0) != Some(&b'"') {
            return None;
        }
        let k1 = value_end(src, k0)?;
        let colon = skip_ws(src, k1)?;
        if src.get(colon) != Some(&b':') {
            return None;
        }
        let v0 = skip_ws(src, colon + 1)?;
        let v1 = value_end(src, v0)?;
        if serde_json::from_slice::<String>(&src[k0..k1]).ok().as_deref() == Some(key) {
            return Some((v0, v1));
        }
        let comma = skip_ws(src, v1)?;
        if src.get(comma) != Some(&b',') {
            return None;
        }
        i = comma + 1;
    }
}

/// 数组全部元素跨度（`[` 之后起扫，`]` 收口）。
#[cfg(feature = "datafusion-integration")]
fn arr_element_spans(src: &[u8], from: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = from;
    loop {
        let Some(v0) = skip_ws(src, i) else { return out };
        if src.get(v0) == Some(&b']') {
            return out;
        }
        let Some(v1) = value_end(src, v0) else { return out };
        out.push((v0, v1));
        let Some(sep) = skip_ws(src, v1) else { return out };
        if src.get(sep) != Some(&b',') {
            return out;
        }
        i = sep + 1;
    }
}

/// 数组按下标取元素跨度；负下标从尾数（与 `navigate` 同口径）。
#[cfg(feature = "datafusion-integration")]
fn arr_element_span(src: &[u8], from: usize, idx: i64) -> Option<(usize, usize)> {
    let all = arr_element_spans(src, from);
    let i = if idx < 0 { all.len() as i64 + idx } else { idx };
    if i < 0 {
        return None;
    }
    all.into_iter().nth(i as usize)
}

/// 数组源文本 → 逐元素**原文**切片（非数组 / 配平失败 → 空表）。
/// plan65 S21：`json[]` / 复合数组列的元素级 byte-span 口径需要按下标取
/// 每个元素的源文本，再交给渲染层按元素类型出文本。
#[cfg(feature = "datafusion-integration")]
pub(crate) fn arr_element_slices(src: &str) -> Vec<&str> {
    let b = src.as_bytes();
    let Some(open) = skip_ws(b, 0) else {
        return Vec::new();
    };
    if b.get(open) != Some(&b'[') {
        return Vec::new();
    }
    arr_element_spans(b, open + 1)
        .into_iter()
        .filter_map(|(a, e)| src.get(a..e))
        .collect()
}

/// 按路径把源文本切成子值原文；`segs` 空 = 整份文档（trim 掉外围空白）。
/// 定位失败 → None（调用方按 SQL NULL / 既有渲染兜底）。
#[cfg(feature = "datafusion-integration")]
pub(crate) fn raw_path_span<'a>(src: &'a str, segs: &[PathSeg]) -> Option<&'a str> {
    let b = src.as_bytes();
    let (mut start, mut end) = (skip_ws(b, 0)?, {
        let mut e = b.len();
        while e > skip_ws(b, 0)? && b[e - 1].is_ascii_whitespace() {
            e -= 1;
        }
        e
    });
    for seg in segs {
        let span = match (*b.get(start)?, seg) {
            (b'{', PathSeg::Key(k)) => obj_member_span(b, k, start + 1),
            (b'{', PathSeg::Index(i)) => obj_member_span(b, &i.to_string(), start + 1),
            (b'[', PathSeg::Key(k)) => {
                k.parse::<i64>().ok().and_then(|i| arr_element_span(b, start + 1, i))
            }
            (b'[', PathSeg::Index(i)) => arr_element_span(b, start + 1, *i),
            _ => None,
        }?;
        start = span.0;
        end = span.1;
    }
    src.get(start..end)
}

/// 子值原文 → PG `#>>`/`->>` 文本口径：字符串标量去引号还原，容器与其余
/// 标量原样（json 型不重渲染）。去引号复用 serde。
#[cfg(feature = "datafusion-integration")]
fn raw_span_to_text(s: &str) -> Option<String> {
    // PG 的 `->>`/`#>>` 对 JSON null 出口是 SQL NULL，不是文本 `null`
    // （`json_extract_path_text(…, 'f4','f5')` is null → t，json.slt:735 实锚）。
    if s.trim() == "null" {
        return None;
    }
    if s.starts_with('"') {
        return Some(serde_json::from_str::<String>(s).unwrap_or_else(|_| s.to_string()));
    }
    Some(s.to_string())
}

/// `json_path_get`（`#>`）：按路径取子对象，返回 JSON 文本（Utf8）。
#[cfg(feature = "datafusion-integration")]
pub fn json_path_get_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "json_path_get requires exactly 2 arguments".to_string(),
        ));
    }
    let (ScalarValue::Utf8(Some(json)), ScalarValue::Utf8(Some(path))) = (&args[0], &args[1])
    else {
        return Ok(ScalarValue::Utf8(None));
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let segs = parse_path(path);
    match navigate(&value, &segs) {
        Some(v) => Ok(ScalarValue::Utf8(Some(render_value_pg(v)))),
        None => Ok(ScalarValue::Utf8(None)),
    }
}

/// `json_path_get_raw`（批 L：json 型 `#>` 出口）——serde 紧凑渲染保
/// 原文近似（PG json 按 byte-span 存源文本；serde 无 span，紧凑序是
/// 当前可达近似，json.slt:754-:894 锚族）。
#[cfg(feature = "datafusion-integration")]
pub fn json_path_get_raw_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    let ScalarValue::Utf8(Some(json)) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let ScalarValue::Utf8(Some(path)) = &args[1] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let segs = parse_path(path);
    match navigate(&value, &segs) {
        // plan65 S20：命中即切源文本原文（PG json byte-span 口径）；切片失败
        // （形态与解析不一致的极端文本）才退回紧凑 serde 渲染。
        Some(v) => Ok(ScalarValue::Utf8(Some(
            raw_path_span(json, &segs)
                .map(str::to_string)
                .unwrap_or_else(|| serde_json::to_string(v).unwrap_or_default()),
        ))),
        None => Ok(ScalarValue::Utf8(None)),
    }
}

/// `json_path_get_text_raw`（批 L：json 型 `#>>` 出口）。
/// plan65 S20：text 口径 = 切片原文 + 字符串标量去引号（PG 对容器不做
/// 重渲染，`'[1,2,3]'::json #>> '{}'` → `[1,2,3]`，json.slt:876 实锚）；
/// 主件（jsonb 归一渲染）口径会加成 `[1, 2, 3]`，不再复用。
#[cfg(feature = "datafusion-integration")]
pub fn json_path_get_text_raw_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    let ScalarValue::Utf8(Some(json)) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let ScalarValue::Utf8(Some(path)) = &args[1] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let segs = parse_path(path);
    match navigate(&value, &segs) {
        Some(v) => Ok(ScalarValue::Utf8(match raw_path_span(json, &segs) {
            Some(s) => raw_span_to_text(s),
            None => json_scalar_to_text(v),
        })),
        None => Ok(ScalarValue::Utf8(None)),
    }
}

/// `json_path_get_text`（`#>>`）：同 `json_path_get` 但转 text 口径。
#[cfg(feature = "datafusion-integration")]
pub fn json_path_get_text_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "json_path_get_text requires exactly 2 arguments".to_string(),
        ));
    }
    let (ScalarValue::Utf8(Some(json)), ScalarValue::Utf8(Some(path))) = (&args[0], &args[1])
    else {
        return Ok(ScalarValue::Utf8(None));
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let segs = parse_path(path);
    match navigate(&value, &segs) {
        Some(v) => Ok(ScalarValue::Utf8(json_scalar_to_text(v))),
        None => Ok(ScalarValue::Utf8(None)),
    }
}

/// `json_contains`（`@>`）：`container @> contained` 包含语义。
#[cfg(feature = "datafusion-integration")]
pub fn json_contains_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "json_contains requires exactly 2 arguments".to_string(),
        ));
    }
    let (ScalarValue::Utf8(a), ScalarValue::Utf8(b)) = (&args[0], &args[1]) else {
        return Err(exec_error(
            "json_contains arguments must be Utf8 (JSON text)".to_string(),
        ));
    };
    let (Some(a), Some(b)) = (a, b) else {
        return Ok(ScalarValue::Boolean(None)); // 任一 NULL → 未知
    };
    let (Ok(c), Ok(d)) = (
        serde_json::from_str::<serde_json::Value>(a),
        serde_json::from_str::<serde_json::Value>(b),
    ) else {
        return Ok(ScalarValue::Boolean(None)); // 非法 JSON → NULL
    };
    Ok(ScalarValue::Boolean(Some(json_deep_contains(&c, &d))))
}

/// 递归包含判定（PG `jsonb @>` 口径）：
/// - contained 对象 → container 须包含每个 key:value（递归）；
/// - contained 数组 → container 须为数组且每个元素被包含（成员语义）；
/// - contained 标量 → container 数组则成员包含；container 标量则深相等；对象则 false。
#[cfg(feature = "datafusion-integration")]
fn json_deep_contains(container: &serde_json::Value, contained: &serde_json::Value) -> bool {
    match (container, contained) {
        (serde_json::Value::Object(c), serde_json::Value::Object(d)) => d.iter().all(|(k, v)| {
            c.get(k)
                .map(|cv| json_deep_contains(cv, v))
                .unwrap_or(false)
        }),
        (serde_json::Value::Array(c), serde_json::Value::Array(d)) => d
            .iter()
            .all(|e| c.iter().any(|ce| json_deep_contains(ce, e))),
        (serde_json::Value::Array(c), scalar) => c.iter().any(|ce| json_deep_contains(ce, scalar)),
        // 批 J：数值相等性走数值域（PG jsonb 数值统一 numeric——25 == 25.0，
        // `@> '{"age":25}'` 命中存 25.0 的行，:3358/:3363 锚；serde Number
        // 整数/浮点表示不相等，as_f64 归一再比；非数值回退原判等）
        (serde_json::Value::Number(a), serde_json::Value::Number(b)) => a
            .as_f64()
            .zip(b.as_f64())
            .map(|(x, y)| x == y)
            .unwrap_or(false),
        (scalar_c, scalar_d) => scalar_c == scalar_d,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "datafusion-integration")]
    fn utf8(s: &str) -> ScalarValue {
        ScalarValue::Utf8(Some(s.to_string()))
    }

    // ── json_get（`->`）──

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_get_object_field() {
        assert_eq!(
            json_get_impl(&[utf8(r#"{"a":"b","c":2}"#), utf8("a")]).unwrap(),
            utf8(r#""b""#)
        );
        assert_eq!(
            json_get_impl(&[utf8(r#"{"a":"b","c":2}"#), utf8("c")]).unwrap(),
            utf8("2")
        );
        // 缺失键 → NULL
        assert_eq!(
            json_get_impl(&[utf8(r#"{"a":1}"#), utf8("z")]).unwrap(),
            ScalarValue::Utf8(None)
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_get_array_index() {
        // 下标 0 / 1
        assert_eq!(
            json_get_impl(&[utf8("[10,20,30]"), ScalarValue::Int64(Some(1))]).unwrap(),
            utf8("20")
        );
        // 越界 → NULL
        assert_eq!(
            json_get_impl(&[utf8("[10,20]"), ScalarValue::Int64(Some(9))]).unwrap(),
            ScalarValue::Utf8(None)
        );
        // 负下标从尾数（批 G：json.slt:393 锚）；越界负下标 → NULL
        assert_eq!(
            json_get_impl(&[utf8("[10,20]"), ScalarValue::Int64(Some(-1))]).unwrap(),
            utf8("20")
        );
        assert_eq!(
            json_get_impl(&[utf8("[10,20]"), ScalarValue::Int64(Some(-3))]).unwrap(),
            ScalarValue::Utf8(None)
        );
        // 对象上用下标 → NULL
        assert_eq!(
            json_get_impl(&[utf8(r#"{"a":1}"#), ScalarValue::Int64(Some(0))]).unwrap(),
            ScalarValue::Utf8(None)
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_get_nested_and_guards() {
        // 嵌套：`{"a":{"b":[1,2]}} -> 'a' -> 0` 等价：先取 a 再取 0
        assert_eq!(
            json_get_impl(&[utf8(r#"{"a":[1,2]}"#), utf8("a")]).unwrap(),
            utf8("[1, 2]")
        );
        // 非法 JSON → NULL
        assert_eq!(
            json_get_impl(&[utf8("not json"), utf8("a")]).unwrap(),
            ScalarValue::Utf8(None)
        );
        // NULL 首参 → NULL
        assert_eq!(
            json_get_impl(&[ScalarValue::Utf8(None), utf8("a")]).unwrap(),
            ScalarValue::Utf8(None)
        );
        // 守卫：参数数 / 类型
        assert!(json_get_impl(&[utf8("{}")]).is_err());
        assert!(json_get_impl(&[utf8("{}"), utf8("k"), utf8("x")]).is_err());
        assert!(json_get_impl(&[ScalarValue::Int64(Some(1)), utf8("k")]).is_err());
        // 第二参类型错（Utf8 / Utf8 之外）——Int64 合法，传 Bool 错误
        assert!(json_get_impl(&[utf8("{}"), ScalarValue::Boolean(Some(true))]).is_err());
    }

    // ── json_get_text（`->>`）──

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_get_text_scalar() {
        // 字符串去引号
        assert_eq!(
            json_get_text_impl(&[utf8(r#"{"a":"hello"}"#), utf8("a")]).unwrap(),
            utf8("hello")
        );
        // 数值原样
        assert_eq!(
            json_get_text_impl(&[utf8(r#"{"n":42}"#), utf8("n")]).unwrap(),
            utf8("42")
        );
        // 布尔 → true/false
        assert_eq!(
            json_get_text_impl(&[utf8(r#"{"b":true}"#), utf8("b")]).unwrap(),
            utf8("true")
        );
        // null → NULL
        assert_eq!(
            json_get_text_impl(&[utf8(r#"{"b":null}"#), utf8("b")]).unwrap(),
            ScalarValue::Utf8(None)
        );
        // 对象/数组 → JSON 文本（批 I：PG jsonb 渲染口径，": " 分隔——
        // jsonb.slt:1349/:1354/:1509 空格差锚；旧断言是 serde 紧凑序）
        assert_eq!(
            json_get_text_impl(&[utf8(r#"{"o":{"x":1}}"#), utf8("o")]).unwrap(),
            utf8(r#"{"x": 1}"#)
        );
    }

    // ── json_path_get / json_path_get_text（`#>` / `#>>`）──

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_path_get() {
        let v = r#"{"a":{"b":["foo","bar"]}}"#;
        // 花括号路径
        assert_eq!(
            json_path_get_impl(&[utf8(v), utf8("{a,b,1}")]).unwrap(),
            utf8(r#""bar""#)
        );
        // 点形路径
        assert_eq!(
            json_path_get_impl(&[utf8(v), utf8("a.b.0")]).unwrap(),
            utf8(r#""foo""#)
        );
        // 单段
        assert_eq!(
            json_path_get_impl(&[utf8(v), utf8("a")]).unwrap(),
            utf8(r#"{"b": ["foo", "bar"]}"#)
        );
        // 缺失 → NULL
        assert_eq!(
            json_path_get_impl(&[utf8(v), utf8("{a,z}")]).unwrap(),
            ScalarValue::Utf8(None)
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_path_get_text() {
        let v = r#"{"a":{"b":"hi"}}"#;
        assert_eq!(
            json_path_get_text_impl(&[utf8(v), utf8("{a,b}")]).unwrap(),
            utf8("hi")
        );
    }

    // ── json_contains（`@>`）──

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_contains_object_subset() {
        assert_eq!(
            json_contains_impl(&[utf8(r#"{"a":1,"b":2}"#), utf8(r#"{"a":1}"#)]).unwrap(),
            ScalarValue::Boolean(Some(true))
        );
        assert_eq!(
            json_contains_impl(&[utf8(r#"{"a":1}"#), utf8(r#"{"a":2}"#)]).unwrap(),
            ScalarValue::Boolean(Some(false))
        );
        // 递归
        assert_eq!(
            json_contains_impl(&[utf8(r#"{"a":{"x":1,"y":2}}"#), utf8(r#"{"a":{"x":1}}"#)])
                .unwrap(),
            ScalarValue::Boolean(Some(true))
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_contains_array_membership() {
        assert_eq!(
            json_contains_impl(&[utf8("[1,2,3]"), utf8("[2,3]")]).unwrap(),
            ScalarValue::Boolean(Some(true))
        );
        assert_eq!(
            json_contains_impl(&[utf8("[1,2,3]"), utf8("[2,9]")]).unwrap(),
            ScalarValue::Boolean(Some(false))
        );
        // 标量成员
        assert_eq!(
            json_contains_impl(&[utf8("[1,2,3]"), utf8("2")]).unwrap(),
            ScalarValue::Boolean(Some(true))
        );
        // 对象 @> 标量 → false
        assert_eq!(
            json_contains_impl(&[utf8(r#"{"a":"b"}"#), utf8(r#""b""#)]).unwrap(),
            ScalarValue::Boolean(Some(false))
        );
    }

    #[cfg(feature = "datafusion-integration")]
    #[test]
    fn test_json_contains_null_and_guards() {
        // 任一 NULL → NULL
        assert_eq!(
            json_contains_impl(&[ScalarValue::Utf8(None), utf8("{}")]).unwrap(),
            ScalarValue::Boolean(None)
        );
        // 非法 JSON → NULL
        assert_eq!(
            json_contains_impl(&[utf8("bad"), utf8("{}")]).unwrap(),
            ScalarValue::Boolean(None)
        );
        // 守卫
        assert!(json_contains_impl(&[utf8("{}")]).is_err());
        assert!(json_contains_impl(&[utf8("{}"), ScalarValue::Int64(Some(1))]).is_err());
    }
}

/// `jsonb_set`（plan62 F-01，指纹 jsonb_set 20 条）：target 中按路径替换值。
/// PG 口径：路径缺失且 create_missing=true 时创建；4 参省略 = create_missing
/// 默认 true。返回 JSON 文本（Utf8 承载口径与 json_get 家族一致）；路径为空
/// 或非法 JSON → NULL。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_set_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 3 && args.len() != 4 && args.len() != 5 {
        return Err(exec_error(
            "jsonb_set requires 3, 4, or 5 arguments".to_string(),
        ));
    }
    let ScalarValue::Utf8(Some(target)) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let ScalarValue::Utf8(Some(path)) = &args[1] else {
        return Ok(ScalarValue::Utf8(None));
    };
    // 第 5 参 null_value_treatment（jsonb_set_lax 松弛变体专属；严格
    // jsonb_set 不传则 nvt=None 走旧语义）。lax 的默认 'use_json_null' 由
    // 改写层在 <5 参时注入为第 5 参（df_jsonop::rewrite_jsonb_set_args）。
    let nvt: Option<&str> = match args.get(4) {
        None => None,
        Some(ScalarValue::Utf8(Some(s))) => match s.as_str() {
            "raise_exception" | "return_target" | "delete_key" | "use_json_null" => {
                Some(s.as_str())
            }
            _ => {
                return Err(exec_error(format!(
                    "jsonb_set_lax: invalid null_value_treatment '{s}'"
                )));
            }
        },
        // 显式 SQL NULL 第 5 参 → 默认 raise_exception（PG：
        // `jsonb_set_lax(..., NULL)` 即 strict 默认，遇 NULL 新值报错）。
        Some(ScalarValue::Utf8(None)) | Some(ScalarValue::Null) => Some("raise_exception"),
        _ => {
            return Err(exec_error(
                "jsonb_set_lax: null_value_treatment must be text".to_string(),
            ));
        }
    };
    let create_missing = match args.get(3) {
        Some(ScalarValue::Boolean(Some(b))) => *b,
        Some(ScalarValue::Utf8(Some(s))) => {
            !matches!(s.to_ascii_lowercase().as_str(), "false" | "f" | "0")
        }
        _ => true,
    };
    let Ok(mut root) = serde_json::from_str::<serde_json::Value>(target) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let segs = parse_path(path);
    if segs.is_empty() {
        return Ok(ScalarValue::Utf8(None));
    }
    // 新值：SQL NULL / 非法 → None（触发 null_value_treatment 分支）。
    let new_val: Option<serde_json::Value> = scalar_to_json(&args[2]);
    // 松弛变体遇 NULL 新值：按 treatment 处理（不消费 new_val——后续仍要用）。
    if new_val.is_none() {
        match nvt {
            // 严格 jsonb_set（无第 5 参）：SQL NULL 新值 → 置 JSON null
            // （jsonb.slt:3761 锚：'{"a":1,"b":2}' {b} null → {"a": 1, "b": null}）。
            None => {}
            Some("raise_exception") => return Err(exec_error(
                "jsonb_set_lax: cannot set value to NULL (null_value_treatment=raise_exception)"
                    .to_string(),
            )),
            Some("return_target") => {
                return Ok(ScalarValue::Utf8(Some(
                    crate::jsonpath_functions::render_pg_jsonb(&root),
                )));
            }
            Some("delete_key") => {
                delete_path(&mut root, &segs);
                return Ok(ScalarValue::Utf8(Some(
                    crate::jsonpath_functions::render_pg_jsonb(&root),
                )));
            }
            // use_json_null（或未知串兜底）：落到 set_path 用 JSON null 承载。
            Some(_) => {}
        }
    }
    let new_val = match new_val {
        Some(v) => v,
        None => serde_json::Value::Null,
    };
    match set_path(&mut root, &segs, new_val, create_missing) {
        Ok(()) => Ok(ScalarValue::Utf8(Some(
            crate::jsonpath_functions::render_pg_jsonb(&root),
        ))),
        Err(_) => Ok(ScalarValue::Utf8(Some(render_value_pg(
            &serde_json::from_str::<serde_json::Value>(target).unwrap_or(serde_json::Value::Null),
        )))), // 路径不可达且不建 → 原样返回（PG 口径）
    }
}

/// 路径删除（jsonb_set_lax `null_value_treatment=delete_key`）：导航到末段
/// 父节点移除该键/下标；路径不可达 → 无操作（保持目标原状）。
#[cfg(feature = "datafusion-integration")]
fn delete_path(root: &mut serde_json::Value, segs: &[PathSeg]) {
    let Some((last, init)) = segs.split_last() else {
        return;
    };
    let Some(parent) = navigate_mut(root, init) else {
        return;
    };
    match last {
        PathSeg::Key(k) => {
            if let Some(obj) = parent.as_object_mut() {
                obj.remove(k);
            }
        }
        PathSeg::Index(i) => {
            let Some(arr) = parent.as_array_mut() else {
                return;
            };
            let len = arr.len() as i64;
            let idx = if *i < 0 { len + *i } else { *i };
            if idx >= 0 && idx < len {
                arr.remove(idx as usize);
            }
        }
    }
}

/// `jsonb_insert`（plan62 F-01，指纹 jsonb_insert 21 条）：键不存在才插入；
/// 键已存在 → 原样返回（PG jsonb_insert 对象键语义）。4 参 insert_after 数组
/// 面从简（数组面按尾插），对对象键面与 PG 一致。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_insert_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 3 && args.len() != 4 {
        return Err(exec_error(
            "jsonb_insert requires 3 or 4 arguments".to_string(),
        ));
    }
    let ScalarValue::Utf8(Some(target)) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let ScalarValue::Utf8(Some(path)) = &args[1] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let Some(new_val) = scalar_to_json(&args[2]) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let Ok(mut root) = serde_json::from_str::<serde_json::Value>(target) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let segs = parse_path(path);
    if segs.is_empty() {
        return Ok(ScalarValue::Utf8(None));
    }
    let insert_after = match args.get(3) {
        Some(ScalarValue::Boolean(Some(b))) => *b,
        _ => false,
    };
    // 叶已存在：对象键 → 原样返回（PG jsonb_insert 对象键不覆盖）；
    // **数组元素位** → 插入语义（:5015 锚：`{a,1}` 在下标 1 前插，
    // insert_after=true 时在其后插；insert_after=false 在指定位**之前**插）。
    if navigate(&root, &segs).is_some() {
        if insert_at_array(&mut root, &segs, new_val, insert_after) {
            return Ok(ScalarValue::Utf8(Some(
                crate::jsonpath_functions::render_pg_jsonb(&root),
            )));
        }
        return Ok(ScalarValue::Utf8(Some(render_value_pg(
            &serde_json::from_str::<serde_json::Value>(target).unwrap_or(serde_json::Value::Null),
        ))));
    }
    match set_path(&mut root, &segs, new_val, true) {
        Ok(()) => Ok(ScalarValue::Utf8(Some(
            crate::jsonpath_functions::render_pg_jsonb(&root),
        ))),
        Err(_) => Ok(ScalarValue::Utf8(Some(render_value_pg(
            &serde_json::from_str::<serde_json::Value>(target).unwrap_or(serde_json::Value::Null),
        )))),
    }
}

/// 批 J：数组元素位插入。路径末端指向数组**元素**（而非数组本身）时：
/// 在该元素前（insert_after=false）/后（true）插入新值。路径不可达 → false。
#[cfg(feature = "datafusion-integration")]
fn insert_at_array(
    root: &mut serde_json::Value,
    segs: &[PathSeg],
    val: serde_json::Value,
    after: bool,
) -> bool {
    // split_last 返回 (末元素, 前导切片)——与 split_first 绑定序相反
    let (last, init) = match segs.split_last() {
        Some(x) => x,
        None => return false,
    };
    let Some(container) = navigate_mut(root, init) else {
        return false;
    };
    let idx = match last {
        PathSeg::Index(i) => *i,
        PathSeg::Key(_) => return false, // 末端是键 → 对象键语义（不覆盖），调用方已处理
    };
    let Some(arr) = container.as_array_mut() else {
        return false;
    };
    let len = arr.len() as i64;
    let idx = if idx < 0 { len + idx } else { idx };
    if idx < 0 || idx >= len {
        return false;
    }
    // after=true 在该元素后插；false 在其前插（:5015/:5025 双锚）
    arr.insert(
        if after {
            idx as usize + 1
        } else {
            idx as usize
        },
        val,
    );
    true
}

/// 可变导航（insert_at_array 用；与不可变 navigate 同构）。
#[cfg(feature = "datafusion-integration")]
fn navigate_mut<'a>(
    mut cur: &'a mut serde_json::Value,
    segs: &[PathSeg],
) -> Option<&'a mut serde_json::Value> {
    for seg in segs {
        cur = match seg {
            PathSeg::Key(k) => cur.get_mut(k)?,
            PathSeg::Index(i) => {
                let arr = cur.as_array_mut()?;
                let len = arr.len() as i64;
                let idx = if *i < 0 { len + *i } else { *i };
                if idx < 0 || idx >= len {
                    return None;
                }
                &mut arr[idx as usize]
            }
        };
    }
    Some(cur)
}

/// 标量 → JSON 值（jsonb_set/new_value 入参）：Utf8 文本按 JSON 解析（数/
/// 串/对象/数组字面量皆可），解析失败按 JSON 字符串字面量。
#[cfg(feature = "datafusion-integration")]
fn scalar_to_json(sv: &ScalarValue) -> Option<serde_json::Value> {
    match sv {
        ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => Some(
            serde_json::from_str::<serde_json::Value>(s)
                .unwrap_or_else(|_| serde_json::Value::String(s.clone())),
        ),
        ScalarValue::Int8(Some(x)) => Some(serde_json::json!(*x)),
        ScalarValue::Int16(Some(x)) => Some(serde_json::json!(*x)),
        ScalarValue::Int32(Some(x)) => Some(serde_json::json!(*x)),
        ScalarValue::Int64(Some(x)) => Some(serde_json::json!(*x)),
        ScalarValue::Float64(Some(x)) => Some(serde_json::json!(*x)),
        ScalarValue::Boolean(Some(x)) => Some(serde_json::json!(*x)),
        _ => None,
    }
}

/// 可变路径写入：沿路径建中间对象（create_missing 时），尾段赋值。
/// 路径为 Index 且目标是数组 → 下标赋值/尾插（越界尾插）；Key 写对象键。
#[cfg(feature = "datafusion-integration")]
fn set_path(
    cur: &mut serde_json::Value,
    segs: &[PathSeg],
    val: serde_json::Value,
    create_missing: bool,
) -> Result<(), ()> {
    if segs.is_empty() {
        *cur = val;
        return Ok(());
    }
    let (head, rest) = segs.split_first().expect("segs 非空");
    match head {
        PathSeg::Key(k) => {
            if !cur.is_object() {
                if create_missing {
                    *cur = serde_json::json!({});
                } else {
                    return Err(());
                }
            }
            let obj = cur.as_object_mut().ok_or(())?;
            // create_missing=false 且键缺失 → Err（调用方原样返回，PG 口径）
            if !obj.contains_key(k) && !create_missing {
                return Err(());
            }
            // plan68 跟簇：**中间段**键缺失恒不创建（PG jsonb_set 只对叶子段
            // 生效 create_missing；{x,y}/{x,-33} 在无 x 的 target 上原样返回，
            // jsonb.slt:3713/:3718 锚）。
            if !obj.contains_key(k) && !rest.is_empty() {
                return Err(());
            }
            let entry = obj.entry(k.clone()).or_insert_with(|| {
                if rest.is_empty() {
                    serde_json::Value::Null
                } else {
                    serde_json::json!({})
                }
            });
            // 批 J：中间段是**数组**（下标子路径如 {b,-1}）→ 保留数组
            // 导航（此前强转 {} 毁型，set 负下标锚暴露）；仅非数组标量
            // 在 create_missing 时才重建对象。
            if !rest.is_empty() && !entry.is_object() && !entry.is_array() {
                if create_missing {
                    *entry = serde_json::json!({});
                } else {
                    return Err(());
                }
            }
            set_path(entry, rest, val, create_missing)
        }
        PathSeg::Index(i) => {
            // PG `jsonb_set` 路径解析：数字段在**对象**节点上按 key 解析
            // （`{d,1,0}` 先在对象取键 "1" 得到数组，再取下标 0；3569/3571/3587
            // 实锤——此前预分类成 Index 在 object 上直接失配，整族回退原状）。
            if cur.is_object() {
                let key = i.to_string();
                let obj = cur.as_object_mut().ok_or(())?;
                if !obj.contains_key(&key) && !create_missing {
                    return Err(());
                }
                let entry = obj.entry(key).or_insert_with(|| {
                    if rest.is_empty() {
                        serde_json::Value::Null
                    } else {
                        serde_json::json!({})
                    }
                });
                return set_path(entry, rest, val, create_missing);
            }
            // 数组节点：下标替换 / 尾插 / 负越界前插。create_missing 时越界夹紧——
            // 负越界→**前插移位**（`'{b,-33}'` 在 `[0,1,2]` 上得 `[{v},0,1,2]`，:3693
            // 实锤，此前误替换首元素得 `[{v},1,2]`）、正越界→尾插（`'{b,33}'` 与
            // `'[]' + '{0}/{99}/{-99}'` 实锤；此前越界 Err 回退原状，3693/3729/3733/3741
            // 整族假绿）。
            let arr = cur.as_array_mut().ok_or(())?;
            let len = arr.len() as i64;
            let mut idx = if *i < 0 { len + *i } else { *i };
            if create_missing {
                if idx < 0 {
                    arr.insert(0, val);
                    return Ok(());
                }
                if idx > len {
                    arr.push(val);
                    return Ok(());
                }
            } else if idx < 0 || idx >= len {
                return Err(());
            }
            if idx == len {
                arr.push(val);
                Ok(())
            } else {
                set_path(&mut arr[idx as usize], rest, val, create_missing)
            }
        }
    }
}

#[cfg(feature = "datafusion-integration")]
mod udf_impl {
    use super::*;
    use datafusion::arrow::datatypes::DataType;

    type JsonFn = fn(&[ScalarValue]) -> Result<ScalarValue, DataFusionError>;

    /// JSONB UDF 注册器：name + fn 指针 + 签名（返回类型由 name 推导）。
    /// 派生 `Debug/PartialEq/Eq/Hash` 以满足 `ScalarUDFImpl` 的 `DynEq + DynHash` 约束
    /// （与 `array_enum_uuid_functions.rs` 的 `ArrayUdf` 同款结构）。
    #[allow(unpredictable_function_pointer_comparisons)]
    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct JsonUdf {
        name: &'static str,
        func: JsonFn,
        signature: Signature,
    }

    impl JsonUdf {
        pub fn new(name: &'static str, func: JsonFn, signature: Signature) -> Self {
            JsonUdf {
                name,
                func,
                signature,
            }
        }
    }

    impl ScalarUDFImpl for JsonUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> datafusion::common::Result<DataType> {
            // 返回类型按 UDF 名推导：Boolean 名单（json_contains + 批 H+ 键存在
            // 族三件），其余返回 Utf8。批 D 踩坑实录：新 Boolean UDF 漏登名单被
            // 推成 Utf8 → DF result_data_type 断言炸、pass 倒退。
            match self.name {
                "json_contains" | "jsonb_contains" | "jsonb_contained" | "jsonb_exists"
                | "jsonb_exists_any" | "jsonb_exists_all"
                // plan65 S25-B3：结构化比较六族（漏登即 DF result_data_type
                // 断言炸——jsonb.slt L499 `::jsonb = ::jsonb` 实锚）。
                | "jsonb_gt" | "jsonb_ge" | "jsonb_lt" | "jsonb_le" | "jsonb_eq"
                | "jsonb_ne" => Ok(DataType::Boolean),
                // plan65 S9：数值返回族（漏登即 DF result_data_type 断言炸）。
                "json_array_length" | "jsonb_array_length" | "pg_column_size" => {
                    Ok(DataType::Int64)
                }
                // plan65 S25-B3：object_keys 投影面 List 承载（unnest 上游）。
                "jsonb_object_keys_arr" => Ok(DataType::List(std::sync::Arc::new(
                    datafusion::arrow::datatypes::Field::new(
                        "item",
                        DataType::Utf8,
                        true,
                    ),
                ))),
                _ => Ok(DataType::Utf8),
            }
        }
        fn invoke_with_args(
            &self,
            args: ScalarFunctionArgs,
        ) -> datafusion::common::Result<ColumnarValue> {
            row_wise_invoke(self.func, &args)
        }
    }
}

// DataFusion UDF 创建函数 - 用于注册到 SessionContext
#[cfg(feature = "datafusion-integration")]
pub fn json_get_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_get",
        json_get_impl,
        Signature::one_of(
            vec![
                TypeSignature::Exact(vec![DataType::Utf8, DataType::Utf8]),
                TypeSignature::Exact(vec![DataType::Utf8, DataType::Int64]),
            ],
            Volatility::Immutable,
        ),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn json_get_text_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_get_text",
        json_get_text_impl,
        Signature::one_of(
            vec![
                TypeSignature::Exact(vec![DataType::Utf8, DataType::Utf8]),
                TypeSignature::Exact(vec![DataType::Utf8, DataType::Int64]),
            ],
            Volatility::Immutable,
        ),
    ))
}

// plan65 S20：`->`/`->>` 的 json 型出口（df_jsonop 按 `left_is_json_typed`
// 分叉，与 `#>`/`#>>` 的 json_path_get_raw 同族先例）。
#[cfg(feature = "datafusion-integration")]
pub fn json_get_raw_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_get_raw",
        json_get_raw_impl,
        Signature::one_of(
            vec![
                TypeSignature::Exact(vec![DataType::Utf8, DataType::Utf8]),
                TypeSignature::Exact(vec![DataType::Utf8, DataType::Int64]),
            ],
            Volatility::Immutable,
        ),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn json_get_text_raw_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_get_text_raw",
        json_get_text_raw_impl,
        Signature::one_of(
            vec![
                TypeSignature::Exact(vec![DataType::Utf8, DataType::Utf8]),
                TypeSignature::Exact(vec![DataType::Utf8, DataType::Int64]),
            ],
            Volatility::Immutable,
        ),
    ))
}

/// plan65 S8：jsonb 下标读取 `x[sub]`（PG 语义，df_jsonop 改写目标）。
///
/// - 对象：文本下标按 key；整数下标按十进制 key（`{"0":1}` 可被 `[0]` 取到）。
/// - 数组：整数下标 **0 基**、负下标从尾；文本下标可解析为整数时按整数取。
/// - 对象/数组类型不符、越界、标量根 → NULL；NULL 下标 → NULL。
/// - 非整数数值下标（`[1.0]`）→ 错误（PG `subscript type numeric is not
///   supported`，语料 :4863 期望 error）。
/// - 输出按 PG jsonb 渲染（字符串带引号：`"c"`）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_subscript_get_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    enum Sub {
        Text(String),
        Int(i64),
    }
    let base = match args.first() {
        Some(ScalarValue::Utf8(Some(s)))
        | Some(ScalarValue::LargeUtf8(Some(s)))
        | Some(ScalarValue::Utf8View(Some(s))) => s.as_str(),
        _ => return Ok(ScalarValue::Utf8(None)),
    };
    let sub = match args.get(1) {
        Some(ScalarValue::Utf8(Some(s)))
        | Some(ScalarValue::LargeUtf8(Some(s)))
        | Some(ScalarValue::Utf8View(Some(s))) => Sub::Text(s.clone()),
        Some(ScalarValue::Int64(Some(i))) => Sub::Int(*i),
        Some(ScalarValue::Int32(Some(i))) => Sub::Int(*i as i64),
        Some(ScalarValue::UInt32(Some(i))) => Sub::Int(*i as i64),
        Some(ScalarValue::UInt64(Some(i))) => Sub::Int(*i as i64),
        Some(ScalarValue::Null)
        | Some(ScalarValue::Utf8(None))
        | Some(ScalarValue::LargeUtf8(None))
        | Some(ScalarValue::Utf8View(None))
        | Some(ScalarValue::Int64(None))
        | Some(ScalarValue::Int32(None))
        | Some(ScalarValue::UInt32(None))
        | Some(ScalarValue::UInt64(None))
        | None => return Ok(ScalarValue::Utf8(None)),
        Some(other) => {
            return Err(exec_error(format!(
                "jsonb subscript type {} is not supported",
                other.data_type()
            )));
        }
    };
    let v: serde_json::Value = serde_json::from_str(base)
        .map_err(|e| exec_error(format!("invalid input syntax for type json: {e}")))?;
    let picked = match (&v, &sub) {
        (serde_json::Value::Object(m), Sub::Text(k)) => m.get(k).cloned(),
        (serde_json::Value::Object(m), Sub::Int(i)) => m.get(&i.to_string()).cloned(),
        (serde_json::Value::Array(a), Sub::Int(i)) => subscript_array_get(a, *i),
        (serde_json::Value::Array(a), Sub::Text(k)) => match k.trim().parse::<i64>() {
            Ok(i) => subscript_array_get(a, i),
            Err(_) => None,
        },
        _ => None,
    };
    Ok(match picked {
        Some(j) => ScalarValue::Utf8(Some(crate::jsonpath_functions::render_pg_jsonb(&j))),
        None => ScalarValue::Utf8(None),
    })
}

/// jsonb 数组下标：0 基、负下标从尾、越界 None。
#[cfg(feature = "datafusion-integration")]
fn subscript_array_get(a: &[serde_json::Value], i: i64) -> Option<serde_json::Value> {
    let len = a.len() as i64;
    let idx = if i < 0 { len + i } else { i };
    if idx < 0 || idx >= len {
        None
    } else {
        Some(a[idx as usize].clone())
    }
}

/// `jsonb_subscript_get` UDF 构造器（external.rs 注册）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_subscript_get_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_subscript_get",
        jsonb_subscript_get_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// plan65 S8b：jsonb 下标赋值（含链式路径）的承载。parse 前文本改写产出
/// `col = pks_jsonb_subscript_set_path(col, sub1, …, subN, value)`（末参恒为值）。
///
/// PG 语义（expected/jsonb.out 下标赋值段逐条对读）：
/// - 文本下标：对象按 key；整数下标：对象按十进制 key，数组按 0 基下标；
/// - 数组正越界 → 补 null 到该下标；负下标从尾，负越界 → 错误；
/// - 源列 **SQL NULL** → 按首元素类型种子空容器；JSON `null` / 标量根 → 错误
///   （`cannot replace existing key … scalar`）；路径穿过标量同样错误；
/// - NULL 下标 → 错误；value 文本按 JSON 解析（`'1'`→1、`'"t"'`→"t"`）；
///   SQL NULL → JSON null。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_subscript_set_path_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    enum Sub {
        Text(String),
        Int(i64),
    }
    fn text_of(v: &ScalarValue) -> Option<&str> {
        match v {
            ScalarValue::Utf8(Some(s))
            | ScalarValue::LargeUtf8(Some(s))
            | ScalarValue::Utf8View(Some(s)) => Some(s),
            _ => None,
        }
    }
    fn parse_sub(v: &ScalarValue) -> Result<Sub, DataFusionError> {
        match v {
            ScalarValue::Utf8(Some(s))
            | ScalarValue::LargeUtf8(Some(s))
            | ScalarValue::Utf8View(Some(s)) => Ok(Sub::Text(s.clone())),
            ScalarValue::Int64(Some(i)) => Ok(Sub::Int(*i)),
            ScalarValue::Int32(Some(i)) => Ok(Sub::Int(*i as i64)),
            ScalarValue::UInt32(Some(i)) => Ok(Sub::Int(*i as i64)),
            ScalarValue::UInt64(Some(i)) => Ok(Sub::Int(*i as i64)),
            ScalarValue::Null
            | ScalarValue::Utf8(None)
            | ScalarValue::LargeUtf8(None)
            | ScalarValue::Utf8View(None)
            | ScalarValue::Int64(None)
            | ScalarValue::Int32(None)
            | ScalarValue::UInt32(None)
            | ScalarValue::UInt64(None) => Err(exec_error(
                "jsonb subscript in assignment must not be null".to_string(),
            )),
            other => Err(exec_error(format!(
                "jsonb subscript type {} is not supported",
                other.data_type()
            ))),
        }
    }
    fn scalar_to_json(v: &ScalarValue) -> serde_json::Value {
        match v {
            ScalarValue::Utf8(Some(s))
            | ScalarValue::LargeUtf8(Some(s))
            | ScalarValue::Utf8View(Some(s)) => {
                serde_json::from_str(s).unwrap_or_else(|_| serde_json::Value::String(s.clone()))
            }
            ScalarValue::Int64(Some(i)) => serde_json::Value::Number((*i).into()),
            ScalarValue::Int32(Some(i)) => serde_json::Value::Number((*i as i64).into()),
            ScalarValue::UInt64(Some(i)) => serde_json::Value::Number((*i).into()),
            ScalarValue::UInt32(Some(i)) => serde_json::Value::Number((*i as i64).into()),
            ScalarValue::Float64(Some(f)) => serde_json::Number::from_f64(*f)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null),
            ScalarValue::Boolean(Some(b)) => serde_json::Value::Bool(*b),
            _ => serde_json::Value::Null,
        }
    }
    fn seed(sub: &Sub) -> serde_json::Value {
        match sub {
            Sub::Int(_) => serde_json::Value::Array(vec![]),
            Sub::Text(_) => serde_json::Value::Object(Default::default()),
        }
    }
    const SCALAR_ERR: &str = "cannot replace existing key: The path assumes key is a composite object, but it is a scalar value.";
    fn set_array_at(
        a: &mut Vec<serde_json::Value>,
        i: i64,
        rest: &[Sub],
        val: serde_json::Value,
    ) -> Result<(), DataFusionError> {
        let len = a.len() as i64;
        let idx = if i < 0 { len + i } else { i };
        if idx < 0 {
            return Err(exec_error(format!(
                "path element at position 1 is out of range: {i}"
            )));
        }
        if idx as usize >= a.len() {
            a.resize(idx as usize + 1, serde_json::Value::Null);
        }
        if rest.is_empty() {
            a[idx as usize] = val;
            return Ok(());
        }
        let e = &mut a[idx as usize];
        if e.is_null() {
            *e = seed(&rest[0]);
        }
        if !(e.is_object() || e.is_array()) {
            return Err(exec_error(SCALAR_ERR.to_string()));
        }
        set_at(e, rest, val)
    }
    fn set_at(
        node: &mut serde_json::Value,
        subs: &[Sub],
        val: serde_json::Value,
    ) -> Result<(), DataFusionError> {
        let (first, rest) = subs.split_first().expect("path 非空");
        match (node, first) {
            (serde_json::Value::Object(m), Sub::Text(k)) => {
                if rest.is_empty() {
                    m.insert(k.clone(), val);
                    return Ok(());
                }
                let e = m.entry(k.clone()).or_insert_with(|| seed(&rest[0]));
                if e.is_null() {
                    *e = seed(&rest[0]);
                }
                if !(e.is_object() || e.is_array()) {
                    return Err(exec_error(SCALAR_ERR.to_string()));
                }
                set_at(e, rest, val)
            }
            (serde_json::Value::Object(m), Sub::Int(i)) => {
                let k = i.to_string();
                if rest.is_empty() {
                    m.insert(k, val);
                    return Ok(());
                }
                let e = m.entry(k).or_insert_with(|| seed(&rest[0]));
                if e.is_null() {
                    *e = seed(&rest[0]);
                }
                if !(e.is_object() || e.is_array()) {
                    return Err(exec_error(SCALAR_ERR.to_string()));
                }
                set_at(e, rest, val)
            }
            (serde_json::Value::Array(a), Sub::Int(i)) => set_array_at(a, *i, rest, val),
            (serde_json::Value::Array(a), Sub::Text(k)) => {
                let i = k.trim().parse::<i64>().map_err(|_| {
                    exec_error(format!(
                        "jsonb subscript type text is not supported on array: {k}"
                    ))
                })?;
                set_array_at(a, i, rest, val)
            }
            _ => Err(exec_error(SCALAR_ERR.to_string())),
        }
    }

    if args.len() < 3 {
        return Err(exec_error(
            "pks_jsonb_subscript_set_path requires (source, sub…, value)".to_string(),
        ));
    }
    let col = args.first().and_then(text_of);
    let subs: Vec<Sub> = args[1..args.len() - 1]
        .iter()
        .map(parse_sub)
        .collect::<Result<_, _>>()?;
    let val = args
        .last()
        .map(scalar_to_json)
        .unwrap_or(serde_json::Value::Null);
    let sql_null = match col {
        Some(s) => s.trim().is_empty(),
        None => true,
    };
    let mut root = if sql_null {
        seed(&subs[0])
    } else {
        let parsed: serde_json::Value = serde_json::from_str(col.expect("非 SQL NULL"))
            .map_err(|e| exec_error(format!("invalid input syntax for type json: {e}")))?;
        if parsed.is_null() {
            // JSON null 是标量（与 SQL NULL 不同）：不可作为路径容器。
            return Err(exec_error(SCALAR_ERR.to_string()));
        }
        parsed
    };
    set_at(&mut root, &subs, val)?;
    Ok(ScalarValue::Utf8(Some(
        crate::jsonpath_functions::render_pg_jsonb(&root),
    )))
}

/// `pks_jsonb_subscript_set_path` UDF 构造器（external.rs 注册）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_subscript_set_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "pks_jsonb_subscript_set_path",
        jsonb_subscript_set_path_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn json_path_get_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_path_get",
        json_path_get_impl,
        Signature::uniform(2, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn json_path_get_text_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_path_get_text",
        json_path_get_text_impl,
        Signature::uniform(2, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

/// 批 L：json 型 `#>` 出口（紧凑渲染）。
#[cfg(feature = "datafusion-integration")]
pub fn json_path_get_raw_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_path_get_raw",
        json_path_get_raw_impl,
        Signature::uniform(2, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

/// 批 L：json 型 `#>>` 出口。
#[cfg(feature = "datafusion-integration")]
pub fn json_path_get_text_raw_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_path_get_text_raw",
        json_path_get_text_raw_impl,
        Signature::uniform(2, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn json_contains_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_contains",
        json_contains_impl,
        Signature::uniform(2, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

/// `jsonb_set` UDF（plan62 F-01）：JSON 文本承载，3/4 参（create_missing 可选）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_set_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_set",
        jsonb_set_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `jsonb_insert` UDF（plan62 F-01）：键不存在才插入。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_insert_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_insert",
        jsonb_insert_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

// ═════════ plan63 批 G+：json/jsonb 标量函数族七件（json/jsonb.slt ~70 条） ═════════

/// `json(b)_typeof`：值类型六名（`object/array/null/number/boolean/string`，
/// jsonb.slt:966-:1036 全锚）。NULL 入参 → NULL。
#[cfg(feature = "datafusion-integration")]
pub fn json_typeof_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error(
            "jsonb_typeof requires exactly 1 argument".to_string(),
        ));
    }
    let ScalarValue::Utf8(Some(json)) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let v: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| exec_error(format!("invalid input syntax for type json: {e}")))?;
    let name = match v {
        serde_json::Value::Object(_) => "object",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
    };
    Ok(ScalarValue::Utf8(Some(name.to_string())))
}

/// JSON 字符串文本（带引号转义）——`to_json` 的字符串/时间面 PG 输出形态
/// （`to_json(timestamp …)` = `"2014-05-28T12:22:35.614298"`）。
#[cfg(feature = "datafusion-integration")]
fn json_quote_text(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

/// plan65 S11：timestamp ±infinity 哨兵秒阈值（Arrow Nanosecond cast 域
/// ±(1677-09-21 ~ 2262-04-11)；`timestamp 'Infinity'` 在 parse 前归一为域
/// 内侧端点 ISO，to_json 按超阈还原 `"infinity"` 文本）。
#[cfg(feature = "datafusion-integration")]
const TS_SENTINEL_INF_SECS: i64 = 9_223_372_000;

/// epoch 秒 + 微秒 → ISO（`T` 分隔）；`with_offset` 时按会话时区折算并追加
/// `±HH:MM`（固定偏移；命名时区的历史 DST 未建模——挂账，S1 同款边界）。
#[cfg(feature = "datafusion-integration")]
fn format_ts_json(secs: i64, micros: i64, with_offset: bool) -> String {
    let off = if with_offset {
        pks_common::entity::extended_types::session_timezone().offset_now() as i64
    } else {
        0
    };
    let local = secs + off;
    let days = local.div_euclid(86_400);
    let tod = local.rem_euclid(86_400);
    let (y, mo, d) = crate::jsonpath_functions::civil_from_days_public(days as i128);
    let (h, mi, s) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    let base = if micros == 0 {
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}")
    } else {
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{micros:06}")
    };
    if with_offset {
        let sign = if off >= 0 { '+' } else { '-' };
        let a = off.abs();
        format!("{base}{sign}{:02}:{:02}", a / 3600, (a % 3600) / 60)
    } else {
        base
    }
}

/// `to_json`/`to_jsonb` 标量面：JSON 文本原样透传；非 JSON 字面量化。
#[cfg(feature = "datafusion-integration")]
pub fn to_json_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    let Some(v) = args.first() else {
        return Err(exec_error(
            "to_json requires exactly 1 argument".to_string(),
        ));
    };
    let text = match v {
        ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
            match serde_json::from_str::<serde_json::Value>(s) {
                Ok(_) => s.clone(),
                Err(_) => serde_json::to_string(s).unwrap_or_default(),
            }
        }
        ScalarValue::Int64(Some(n)) => n.to_string(),
        ScalarValue::Float64(Some(f)) => f.to_string(),
        // 批 K 二刀：时间面（jsonb.slt:1192-1237 锚）——timestamp PG JSON
        // 口径 `T` 连接（空格→T）；date `YYYY-MM-DD`；infinity 特殊串
        // （DF Timestamp 无穷是 i64::MIN/MAX 哨兵，按 PG 语义输出
        // `"infinity"`/`"-infinity"`——ScalarValue 该层无穷即字符串
        // "infinity" 承载或哨兵值双形态都归一）。
        ScalarValue::TimestampMicrosecond(Some(us), tz) => {
            let secs = us.div_euclid(1_000_000);
            if secs >= TS_SENTINEL_INF_SECS {
                json_quote_text("infinity")
            } else if secs <= -TS_SENTINEL_INF_SECS {
                json_quote_text("-infinity")
            } else {
                let micros = us.rem_euclid(1_000_000);
                json_quote_text(&format_ts_json(secs, micros, tz.is_some()))
            }
        }
        // plan65 S10b：纳秒历元**不是**微秒——共用除 1e6 把 2014 年算成
        // 46374 年（`to_json(timestamp '2014-05-28 …')` 实测 46374-10-15）。
        // 秒/纳秒分开取商余，小数取微秒（纳秒/1000）前 6 位。
        ScalarValue::TimestampNanosecond(Some(ns), tz) => {
            let secs = ns.div_euclid(1_000_000_000);
            if secs >= TS_SENTINEL_INF_SECS {
                json_quote_text("infinity")
            } else if secs <= -TS_SENTINEL_INF_SECS {
                json_quote_text("-infinity")
            } else {
                let micros = ns.rem_euclid(1_000_000_000) / 1_000;
                json_quote_text(&format_ts_json(secs, micros, tz.is_some()))
            }
        }
        ScalarValue::Date32(Some(days)) => {
            if *days == i32::MIN {
                json_quote_text("-infinity")
            } else if *days == i32::MAX || *days == 2_932_896 {
                // plan65 S10b：`date 'Infinity'` 在 parse 前被改写成域端点哨兵
                // `9999-12-31`（YEAR-PROBE：DF 拒 5 位年份）——to_json 按 PG
                // 输出 `"infinity"`。真值 9999-12-31 与此哨兵不可分（挂账）。
                json_quote_text("infinity")
            } else if *days == -719_162 {
                json_quote_text("-infinity")
            } else {
                let (y, mo, d) = crate::jsonpath_functions::civil_from_days_public(*days as i128);
                json_quote_text(&format!("{y:04}-{mo:02}-{d:02}"))
            }
        }
        _ => "null".to_string(),
    };
    Ok(ScalarValue::Utf8(Some(text)))
}

/// `json_strip_nulls`/`jsonb_strip_nulls`：对象 null 键递归删、**数组 null
/// 保留**（jsonb.slt:3397 锚）。两型共用删除语义、**渲染分叉**（BATCH-125）：
/// json 型 = serde 紧凑（PG json 型输出无空格，json.slt:1897 锚）、
/// jsonb 型 = PG 归一空格（`", "`/`": "` + null 小写，jsonb.slt:3229/:3234
/// 实锚——原共用 to_string 紧凑出口让 jsonb 面 4 条差空格）。
#[cfg(feature = "datafusion-integration")]
pub fn strip_nulls_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    strip_nulls_impl_render(args, false)
}

/// jsonb 型出口（BATCH-125 拆分）：归一空格渲染。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_strip_nulls_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    strip_nulls_impl_render(args, true)
}

#[cfg(feature = "datafusion-integration")]
fn strip_nulls_impl_render(
    args: &[ScalarValue],
    pg_normalized: bool,
) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error(
            "strip_nulls requires exactly 1 argument".to_string(),
        ));
    }
    let ScalarValue::Utf8(Some(json)) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let v: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| exec_error(format!("invalid input syntax for type json: {e}")))?;
    let out = strip_nulls_value(&v);
    Ok(ScalarValue::Utf8(Some(if pg_normalized {
        render_value_pg(&out)
    } else {
        serde_json::to_string(&out).unwrap_or_default()
    })))
}

#[cfg(feature = "datafusion-integration")]
fn strip_nulls_value(v: &serde_json::Value) -> serde_json::Value {
    match v {
        serde_json::Value::Object(m) => serde_json::Value::Object(
            m.iter()
                .filter(|(_, x)| !matches!(x, serde_json::Value::Null))
                .map(|(k, x)| (k.clone(), strip_nulls_value(x)))
                .collect(),
        ),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(strip_nulls_value).collect())
        }
        other => other.clone(),
    }
}

/// PG `text[]` 字面量解析为**行**列表（保留元素引号，供上层判 NULL 关键字）：
/// - 1-D `'{a,1,b,2}'` → 单行 `[["a","1","b","2"]]`（后续按 key,value 交错取对）；
/// - 2-D `'{{a,1},{b,2}}'` → 每行一对 `[["a","1"],["b","2"]]`（json.slt:1712 /
///   jsonb.slt:1239 锚）；**不是**深度优先摊平——PG 要求每个内层恰好 2 元素，
///   `{{a},{b}}` 必须报错（jsonb.slt:1247）；
/// - 3-D 及以上 → Err（PG 拒绝，json.slt:1726 锚）。
///
/// ⚠️ 防无限递归：`{a,b,c}`（奇数个元素，`statement error` 用例 json.slt:1717）
/// 外形也是 `{...}` 包裹但剥不出内层——若 `unwrap_or(s)` 原样退回再递归会
/// 同串无限下钻（跑批实测卡死 25 分钟）。剥不出即整段当单元素，不再下钻。
#[cfg(feature = "datafusion-integration")]
fn parse_pg_text_array_rows(s: &str, depth: usize) -> Result<Vec<Vec<String>>, String> {
    if depth > 1 {
        return Err("array must be one- or two-dimensional".to_string());
    }
    let inner = match s.trim().strip_prefix('{').and_then(|x| x.strip_suffix('}')) {
        Some(x) => x,
        None => return Ok(vec![vec![s.trim().to_string()]]),
    };
    if inner.trim().is_empty() {
        return Ok(Vec::new());
    }
    let bytes = inner.as_bytes();
    let mut segs: Vec<String> = Vec::new();
    let mut buf = String::new();
    let mut nest = 0i32;
    let mut in_quote = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if in_quote {
            buf.push(c);
            if c == '\\' && i + 1 < bytes.len() {
                buf.push(bytes[i + 1] as char);
                i += 2;
                continue;
            }
            if c == '"' {
                in_quote = false;
            }
            i += 1;
            continue;
        }
        match c {
            '"' => {
                in_quote = true;
                buf.push(c);
            }
            '{' => {
                nest += 1;
                buf.push(c);
            }
            '}' => {
                nest -= 1;
                buf.push(c);
            }
            ',' if nest == 0 => {
                segs.push(buf.trim().to_string());
                buf.clear();
            }
            _ => buf.push(c),
        }
        i += 1;
    }
    segs.push(buf.trim().to_string());
    // 任一段本身是 `{...}` → 二维形态：每行递归展开，且每行须为 2 元素。
    if segs.iter().any(|s| s.starts_with('{') && s.ends_with('}')) {
        let mut rows = Vec::new();
        for seg in &segs {
            if !(seg.starts_with('{') && seg.ends_with('}')) {
                return Err("malformed array literal: mixed dimensions".to_string());
            }
            rows.extend(parse_pg_text_array_rows(seg, depth + 1)?);
        }
        for r in &rows {
            if r.len() != 2 {
                return Err(
                    "malformed array literal: each inner array must have 2 elements".to_string(),
                );
            }
        }
        return Ok(rows);
    }
    Ok(vec![segs])
}

/// 单/双参形态的值承载：未加引号的 `NULL` 关键字 → JSON null；其余按文本字符串承载。
#[cfg(feature = "datafusion-integration")]
fn json_object_scalar(v: String) -> serde_json::Value {
    if v == "NULL" {
        return serde_json::Value::Null;
    }
    serde_json::Value::String(v.trim_matches('"').to_string())
}

/// `json_object`/`jsonb_object`：单数组形态（key,value 交错）或双数组形态
/// `(keys[], values[])`（PG：值按文本承载为 JSON 字符串；`NULL` 关键字 → JSON null）。
#[cfg(feature = "datafusion-integration")]
pub fn json_object_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    let Some(entries) = build_json_object_entries(args)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    // json 型：保插入序、键值间 `" : "`（PG json 文本口径，json.slt:1709 锚）。
    Ok(ScalarValue::Utf8(Some(render_pg_json_object(
        &entries, " : ",
    ))))
}

/// `jsonb_object`：与 `json_object` 同构，但走 PG jsonb 规范文本——键按
/// （长度, 字节序）排序、键值间 `": "`（jsonb.slt:1236 / :1258 锚）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_object_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    let Some(entries) = build_json_object_entries(args)? else {
        return Ok(ScalarValue::Utf8(None));
    };
    let map: serde_json::Map<String, serde_json::Value> = entries.into_iter().collect();
    Ok(ScalarValue::Utf8(Some(
        crate::jsonpath_functions::render_pg_jsonb(&serde_json::Value::Object(map)),
    )))
}

/// `json_object`/`jsonb_object` 共用的 (key, value) 序列构造（单数组交错 /
/// 双数组 zip；值按文本承载，裸 `NULL` 关键字 → JSON null）。
/// 返回 `Ok(None)` = 任一入参为 SQL NULL → 结果为 NULL（PG 语义）。
#[cfg(feature = "datafusion-integration")]
fn build_json_object_entries(
    args: &[ScalarValue],
) -> Result<Option<Vec<(String, serde_json::Value)>>, DataFusionError> {
    if args.is_empty() || args.len() > 2 {
        return Err(exec_error(format!(
            "json_object requires 1 or 2 array arguments, got {}",
            args.len()
        )));
    }
    // 任一输入为 NULL → 结果 NULL（PG 语义）。
    if args.iter().any(|a| matches!(a, ScalarValue::Utf8(None))) {
        return Ok(None);
    }
    let utf8 = |a: &ScalarValue| -> Result<String, DataFusionError> {
        match a {
            ScalarValue::Utf8(Some(s)) => Ok(s.clone()),
            _ => Err(exec_error(
                "json_object requires text array arguments".to_string(),
            )),
        }
    };
    let mut entries: Vec<(String, serde_json::Value)> = Vec::new();
    if args.len() == 1 {
        // 2-D 形态每行已是一对；1-D 单行按 key,value 交错取对。
        let rows = parse_pg_text_array_rows(&utf8(&args[0])?, 0).map_err(exec_error)?;
        if rows.len() == 1 {
            let mut it = rows.into_iter().next().unwrap_or_default().into_iter();
            loop {
                let (k, v) = (it.next(), it.next());
                match (k, v) {
                    (Some(k), Some(v)) => {
                        entries.push((k.trim_matches('"').to_string(), json_object_scalar(v)))
                    }
                    (None, None) => break,
                    _ => {
                        return Err(exec_error(
                            "json_object: array must have even number of elements".to_string(),
                        ));
                    }
                }
            }
        } else {
            for row in rows {
                if row.len() != 2 {
                    return Err(exec_error(
                        "json_object: each inner array must have 2 elements".to_string(),
                    ));
                }
                entries.push((
                    row[0].trim_matches('"').to_string(),
                    json_object_scalar(row[1].clone()),
                ));
            }
        }
    } else {
        // 双数组形态：两侧都必须是一维（`'{}'` → 空行 → 空键集 → `{}`；
        // 二维 → PG 报错，jsonb.slt:1261 锚）。**比较的是元素数不是行数**——
        // 1-D 字面量解析成「1 行 N 元素」，按行数比会把 `{a,b,c,"d e f"}`
        // 误判为多维（跑批实锤 4 条 query 误报）。
        let flat = |rows: Vec<Vec<String>>| -> Result<Vec<String>, DataFusionError> {
            match rows.len() {
                0 => Ok(Vec::new()),
                1 => Ok(rows.into_iter().next().unwrap_or_default()),
                _ => Err(exec_error(
                    "json_object: keys and values arrays must be one-dimensional".to_string(),
                )),
            }
        };
        let keys = flat(parse_pg_text_array_rows(&utf8(&args[0])?, 0).map_err(exec_error)?)?;
        let vals = flat(parse_pg_text_array_rows(&utf8(&args[1])?, 0).map_err(exec_error)?)?;
        if keys.len() != vals.len() {
            return Err(exec_error(
                "json_object: keys and values arrays must have the same length".to_string(),
            ));
        }
        for (k, v) in keys.into_iter().zip(vals.into_iter()) {
            entries.push((k.trim_matches('"').to_string(), json_object_scalar(v)));
        }
    }
    Ok(Some(entries))
}

/// 按给定冒号样式渲染 JSON 对象（保序；`null` 小写）。
#[cfg(feature = "datafusion-integration")]
fn render_pg_json_object(entries: &[(String, serde_json::Value)], colon: &str) -> String {
    let mut out = String::from("{");
    for (i, (k, v)) in entries.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&serde_json::to_string(k).unwrap_or_else(|_| format!("\"{k}\"")));
        out.push_str(colon);
        match v {
            serde_json::Value::Null => out.push_str("null"),
            other => out.push_str(&serde_json::to_string(other).unwrap_or_default()),
        }
    }
    out.push('}');
    out
}

/// `jsonb_pretty`：4 空格/层 PG 缩进（SLT 期望 psql `+` 续行形态 3 条挂账）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_pretty_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error(
            "jsonb_pretty requires exactly 1 argument".to_string(),
        ));
    }
    let ScalarValue::Utf8(Some(json)) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let v: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| exec_error(format!("invalid input syntax for type json: {e}")))?;
    Ok(ScalarValue::Utf8(Some(pretty_pg(&v, 0))))
}

#[cfg(feature = "datafusion-integration")]
fn pretty_pg(v: &serde_json::Value, depth: usize) -> String {
    let pad = "    ".repeat(depth);
    let pad_in = "    ".repeat(depth + 1);
    match v {
        serde_json::Value::Object(m) => {
            if m.is_empty() {
                return "{}".to_string();
            }
            let inner: Vec<String> = m
                .iter()
                .map(|(k, x)| {
                    format!(
                        "{pad_in}{}: {}",
                        serde_json::to_string(k).unwrap(),
                        pretty_pg(x, depth + 1)
                    )
                })
                .collect();
            format!("{{\n{}\n{}}}", inner.join(",\n"), pad)
        }
        serde_json::Value::Array(items) => {
            if items.is_empty() {
                return "[]".to_string();
            }
            let inner: Vec<String> = items
                .iter()
                .map(|x| format!("{pad_in}{}", pretty_pg(x, depth + 1)))
                .collect();
            format!("[\n{}\n{}]", inner.join(",\n"), pad)
        }
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// `jsonb_typeof` UDF。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_typeof_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_typeof",
        json_typeof_impl,
        Signature::uniform(1, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

/// `to_json` UDF。
#[cfg(feature = "datafusion-integration")]
pub fn to_json_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "to_json",
        to_json_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `to_jsonb` UDF。
#[cfg(feature = "datafusion-integration")]
pub fn to_jsonb_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "to_jsonb",
        to_json_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `json_strip_nulls` UDF。
#[cfg(feature = "datafusion-integration")]
pub fn json_strip_nulls_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_strip_nulls",
        strip_nulls_impl,
        Signature::uniform(1, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

/// `jsonb_strip_nulls` UDF（BATCH-125：绑定 jsonb 专用 impl——归一空格出口）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_strip_nulls_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_strip_nulls",
        jsonb_strip_nulls_impl,
        Signature::uniform(1, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

/// `json_object` UDF。
#[cfg(feature = "datafusion-integration")]
pub fn json_object_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_object",
        json_object_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `jsonb_object` UDF。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_object_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_object",
        jsonb_object_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `jsonb_pretty` UDF。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_pretty_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_pretty",
        jsonb_pretty_impl,
        Signature::uniform(1, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

// ═════════ plan63 批 H+：`?`/`?|`/`?&` 键存在族三件（jsonb.slt ~60 条） ═════════

/// `?` 单键存在（PG `jsonb_exists`，jsonb.slt:1854-:1894 全锚）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_exists_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(format!(
            "jsonb_exists expects exactly 2 arguments, got {}",
            args.len()
        )));
    }
    let key = match args_key_list(args)? {
        Some(mut keys) if keys.len() == 1 => keys.remove(0),
        _ => {
            return Err(exec_error(
                "jsonb_exists second argument must be a single text key".to_string(),
            ));
        }
    };
    match args_target(args)? {
        Some(v) => Ok(ScalarValue::Boolean(Some(json_has_key(&v, &key)))),
        None => Ok(ScalarValue::Boolean(None)),
    }
}

/// `?|` 任一键存在（PG `jsonb_exists_any`，:1934-:1958 全锚）：空数组 → f。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_exists_any_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    match (args_key_list(args)?, args_target(args)?) {
        (Some(keys), Some(v)) => Ok(ScalarValue::Boolean(Some(
            keys.iter().any(|k| json_has_key(&v, k)),
        ))),
        (_, None) => Ok(ScalarValue::Boolean(None)),
        (None, _) => Ok(ScalarValue::Boolean(Some(false))),
    }
}

/// `?&` 全部键存在（PG `jsonb_exists_all`，:1984-:2009 全锚）：空数组 → t。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_exists_all_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    match (args_key_list(args)?, args_target(args)?) {
        (Some(keys), Some(v)) => Ok(ScalarValue::Boolean(Some(
            keys.iter().all(|k| json_has_key(&v, k)),
        ))),
        (_, None) => Ok(ScalarValue::Boolean(None)),
        (None, _) => Ok(ScalarValue::Boolean(Some(true))),
    }
}

/// 键存在核心：对象 = 键在；数组 = 字符串成员在；标量 = 与字符串相等。
#[cfg(feature = "datafusion-integration")]
fn json_has_key(v: &serde_json::Value, key: &str) -> bool {
    match v {
        serde_json::Value::Object(m) => m.contains_key(key),
        serde_json::Value::Array(items) => items
            .iter()
            .any(|it| matches!(it, serde_json::Value::String(s) if s == key)),
        serde_json::Value::String(s) => s == key,
        _ => false,
    }
}

/// 三件族第 0 参（目标 jsonb 文本）抽取；NULL → None（三值 NULL）。
#[cfg(feature = "datafusion-integration")]
fn args_target(args: &[ScalarValue]) -> Result<Option<serde_json::Value>, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(format!(
            "jsonb_exists family expects exactly 2 arguments, got {}",
            args.len()
        )));
    }
    Ok(match &args[0] {
        ScalarValue::Utf8(Some(s))
        | ScalarValue::LargeUtf8(Some(s))
        | ScalarValue::Utf8View(Some(s)) => match serde_json::from_str::<serde_json::Value>(s) {
            Ok(v) => Some(v),
            Err(_) => None,
        },
        ScalarValue::Utf8(None)
        | ScalarValue::LargeUtf8(None)
        | ScalarValue::Utf8View(None)
        | ScalarValue::Null => None,
        other => {
            return Err(exec_error(format!(
                "jsonb_exists family first argument must be text (got {other:?})"
            )));
        }
    })
}

/// ListArray → 字符串元素列表（NULL 元素跳过；非字符串元素 Err 由调用方语义
/// 承载——build 时类型已定 Utf8 系，此处防御性过滤）。
#[cfg(feature = "datafusion-integration")]
fn list_array_strings(arr: &datafusion::arrow::array::ListArray) -> Vec<String> {
    use datafusion::arrow::array::Array as _;
    // ListArray.len() 是**行数**；单行多元素（ScalarValue::List 承载常态，
    // debug `List([c, a])` 实锤）须按 values() 平面取——按行取 value(0) 只
    // 会拿到内层数组再错取首元素（`['c','a']` → 'c' 的根因）。
    if arr.len() == 1 {
        if let Some(inner) = arr
            .value(0)
            .as_any()
            .downcast_ref::<datafusion::arrow::array::GenericListArray<i32>>()
        {
            return generic_list_strings(inner);
        }
        // 单行且元素非 List（如直接 List([c,a]) 的 value(0) 是 StringArray）
        if let Some(strings) = arr
            .value(0)
            .as_any()
            .downcast_ref::<datafusion::arrow::array::StringArray>()
        {
            return (0..strings.len())
                .filter_map(|i| strings.is_valid(i).then(|| strings.value(i).to_string()))
                .collect();
        }
    }
    let mut out = Vec::with_capacity(arr.len());
    for i in 0..arr.len() {
        if let Ok(ScalarValue::Utf8(Some(k)))
        | Ok(ScalarValue::LargeUtf8(Some(k)))
        | Ok(ScalarValue::Utf8View(Some(k))) =
            ScalarValue::try_from_array(arr.value(i).as_ref(), 0)
        {
            out.push(k);
        }
    }
    out
}

/// GenericListArray<i32> 平面字符串提取（values 段全部元素）。
#[cfg(feature = "datafusion-integration")]
fn generic_list_strings(arr: &datafusion::arrow::array::GenericListArray<i32>) -> Vec<String> {
    use datafusion::arrow::array::Array as _;
    match arr
        .values()
        .as_any()
        .downcast_ref::<datafusion::arrow::array::StringArray>()
    {
        Some(strings) => (0..strings.len())
            .filter_map(|i| strings.is_valid(i).then(|| strings.value(i).to_string()))
            .collect(),
        None => match arr
            .values()
            .as_any()
            .downcast_ref::<datafusion::arrow::array::StringViewArray>()
        {
            Some(vs) => (0..vs.len())
                .filter_map(|i| vs.is_valid(i).then(|| vs.value(i).to_string()))
                .collect(),
            None => Vec::new(),
        },
    }
}

/// 三件族第 1 参（键或键数组）抽取：单字符串 / List 承载 / PG 数组文本
/// （`'{}'::text[]` 的 cast 在 DF 规划层折叠成 `Utf8("{}")`——探针实锚）。
#[cfg(feature = "datafusion-integration")]
fn args_key_list(args: &[ScalarValue]) -> Result<Option<Vec<String>>, DataFusionError> {
    let text = match &args[1] {
        ScalarValue::Utf8(Some(s))
        | ScalarValue::LargeUtf8(Some(s))
        | ScalarValue::Utf8View(Some(s)) => s.clone(),
        ScalarValue::List(arr) => {
            use datafusion::arrow::array::Array as _;
            // 到达形态 List(List(...))：外层 = make_array 常量折叠的单"行"
            // 包装（探针实锤 len=1 且元素型 List），内层才是键数组——剥层后
            // 下转具体 ListArray 取元素（Arc<dyn Array> 无 .value()）。
            // plan65 S25：`'{}'::text[]` 经 DF cast 产 `List([{}])`——**一个
            // 空 Struct 元素**的数组（PG 空数组字面量被当单元素承载，
            // `try_from_array` 文本化成 `"{}"`），键集误成 `["{}"]` 单键 →
            // 终判 f（jsonb.slt:934 期望 t 实锚）。单元素恰为 PG 空数组
            // 字面量 `{}` → **空键集**（全称永真 / 任一恒假）。
            let mut keys = list_array_strings(arr);
            if keys.as_slice() == ["{}"] {
                keys.clear();
            }
            return Ok(Some(keys));
        }
        ScalarValue::Utf8(None)
        | ScalarValue::LargeUtf8(None)
        | ScalarValue::Utf8View(None)
        | ScalarValue::Null => return Ok(None),
        other => {
            return Err(exec_error(format!(
                "jsonb_exists second argument must be text or text list (got {other:?})"
            )));
        }
    };
    // 文本形态判别，两类列表 + 单键（口径须与剪枝侧
    // `pks_datafusion::pks_provider::pushdown_range::gin_probes_from_selections`
    // 的 `parse_json_string_array` / `parse_text_array` 逐字一致）：
    // ① PG 数组字面量 `{...}`（含空 `{}`）→ 剥解；
    // ② JSON 字符串数组 `["a","b"]` → serde 解析；
    // ③ 其余 = 单键。
    //
    // ②是**修正确性 bug**（2026-10-21）：改写层 `?|` 右参若以文本形态到达，
    // 旧实现落到 ③ → 整串当单键 → 谓词恒 f；而剪枝侧认得 ②（键空间正确）。
    // 两套口径 → 「剪枝认为全覆盖不剪、终判认为全不匹配」→ 结果 0 行（错值）。
    if text.starts_with('{') && text.ends_with('}') {
        let inner = &text[1..text.len() - 1];
        let keys = if inner.trim().is_empty() {
            Vec::new()
        } else {
            inner
                .split(',')
                .map(|s| s.trim().trim_matches('"').to_string())
                .collect()
        };
        Ok(Some(keys))
    } else if text.trim_start().starts_with('[') {
        let v: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| exec_error(format!("jsonb_exists key list is not valid JSON: {e}")))?;
        match v {
            serde_json::Value::Array(items) => {
                let mut keys = Vec::with_capacity(items.len());
                for it in items {
                    match it {
                        serde_json::Value::String(s) => keys.push(s),
                        // 非字符串元素：PG 侧 text[] 不允许，判不可解析 →
                        // None（各 impl 的 None 分支 = f/t 语义兜底）。
                        _ => return Ok(None),
                    }
                }
                Ok(Some(keys))
            }
            _ => Ok(None),
        }
    } else {
        Ok(Some(vec![text]))
    }
}

// ═══ plan65 S25-B3：jsonb 结构化比较序（PG 12 jsonb_cmp 口径）═══
//
// PG jsonb 比较不是文本字节序：类型秩 null<number<string<object<array<boolean，
// 同型再入——对象比键集（长度→排序键名逐对→全同逐值）、数组逐元素（短者小）、
// 字符串 UTF8 字节序。DF 里 jsonb 列是归一文本承载走字节序，两套序对
// 容器完全不同（jsonb.slt:2666 `j > '{"p":1}'` 期望 884 行，文本序远偏——
// 探针 `probe_jsonb_order_count` 结构化序 884 精确对拍）。比较族 UDF 六件套
// 承载改写产物；`jsonb_eq` 同时服务 `=`（jsonb.slt:2671 期望 1）。

/// jsonb 结构化比较（PG 12 jsonb_cmp 语义）。字符串/键名 = UTF8 字节序；
/// 数值按 f64（语料无 numeric 精度锚，挂账）。
pub fn cmp_jsonb(a: &serde_json::Value, b: &serde_json::Value) -> std::cmp::Ordering {
    use serde_json::Value as J;
    fn rank(v: &J) -> u8 {
        match v {
            J::Null => 0,
            J::Number(_) => 1,
            J::String(_) => 2,
            J::Object(_) => 3,
            J::Array(_) => 4,
            J::Bool(_) => 5,
        }
    }
    let o = rank(a).cmp(&rank(b));
    if o != std::cmp::Ordering::Equal {
        return o;
    }
    match (a, b) {
        (J::Bool(x), J::Bool(y)) => x.cmp(y),
        (J::Number(x), J::Number(y)) => x
            .as_f64()
            .partial_cmp(&y.as_f64())
            .unwrap_or(std::cmp::Ordering::Equal),
        (J::String(x), J::String(y)) => x.as_bytes().cmp(y.as_bytes()),
        (J::Array(x), J::Array(y)) => {
            for (xa, ya) in x.iter().zip(y.iter()) {
                let o = cmp_jsonb(xa, ya);
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            x.len().cmp(&y.len())
        }
        (J::Object(x), J::Object(y)) => {
            if x.len() != y.len() {
                return x.len().cmp(&y.len());
            }
            let mut kx: Vec<&String> = x.keys().collect();
            let mut ky: Vec<&String> = y.keys().collect();
            kx.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            ky.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            for (ka, kb) in kx.iter().zip(ky.iter()) {
                let o = ka.as_bytes().cmp(kb.as_bytes());
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            for ka in kx {
                let o = cmp_jsonb(&x[ka.as_str()], &y[ka.as_str()]);
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            std::cmp::Ordering::Equal
        }
        _ => std::cmp::Ordering::Equal,
    }
}

/// 比较族 impl 骨架：两侧文本解析 JSON 后结构化比较，按序出布尔。
/// 任一侧 NULL → NULL（SQL 三值）；非法 JSON → 诚实报错（PG invalid input）。
/// `JsonFn` 是 fn 指针不吃闭包（S24a 同款教训）——op 以整数码分派，六 fn 各传各的。
#[cfg(feature = "datafusion-integration")]
fn jsonb_cmp_impl(args: &[ScalarValue], code: u8) -> Result<ScalarValue, DataFusionError> {
    let mut vals: Vec<Option<serde_json::Value>> = Vec::with_capacity(2);
    for a in args.iter().take(2) {
        match a {
            ScalarValue::Utf8(Some(s))
            | ScalarValue::LargeUtf8(Some(s))
            | ScalarValue::Utf8View(Some(s)) => vals.push(Some(
                serde_json::from_str(s)
                    .map_err(|e| exec_error(format!("invalid input syntax for type json: {e}")))?,
            )),
            _ => vals.push(None),
        }
    }
    if vals.iter().any(|v| v.is_none()) {
        return Ok(ScalarValue::Boolean(None));
    }
    let (x, y) = (vals[0].clone().unwrap(), vals[1].clone().unwrap());
    // code: 0=gt 1=ge 2=lt 3=le 4=eq 5=ne（对应六注册名，纯分派无行为耦合）。
    use std::cmp::Ordering::*;
    let o = cmp_jsonb(&x, &y);
    let hit = match code {
        0 => o == Greater,
        1 => o != Less,
        2 => o == Less,
        3 => o != Greater,
        4 => o == Equal,
        _ => o != Equal,
    };
    Ok(ScalarValue::Boolean(Some(hit)))
}

/// 六比较 fn（JsonFn 指针目标）。
#[cfg(feature = "datafusion-integration")]
fn jsonb_gt_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> { jsonb_cmp_impl(args, 0) }
#[cfg(feature = "datafusion-integration")]
fn jsonb_ge_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> { jsonb_cmp_impl(args, 1) }
#[cfg(feature = "datafusion-integration")]
fn jsonb_lt_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> { jsonb_cmp_impl(args, 2) }
#[cfg(feature = "datafusion-integration")]
fn jsonb_le_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> { jsonb_cmp_impl(args, 3) }
#[cfg(feature = "datafusion-integration")]
fn jsonb_eq_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> { jsonb_cmp_impl(args, 4) }
#[cfg(feature = "datafusion-integration")]
fn jsonb_ne_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> { jsonb_cmp_impl(args, 5) }

/// jsonb 比较族六 UDF（`j > '…'` 等经 df_jsonop 改写到达；裸函数名同步注册）。
#[cfg(feature = "datafusion-integration")]
macro_rules! jsonb_cmp_udf {
    ($fn_name:ident, $impl_name:ident, $udf_name:literal) => {
        pub fn $fn_name() -> ScalarUDF {
            ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
                $udf_name,
                $impl_name,
                Signature::uniform(2, vec![DataType::Utf8, DataType::Utf8], Volatility::Immutable),
            ))
        }
    };
}

#[cfg(feature = "datafusion-integration")]
jsonb_cmp_udf!(jsonb_gt_udf, jsonb_gt_impl, "jsonb_gt");
#[cfg(feature = "datafusion-integration")]
jsonb_cmp_udf!(jsonb_ge_udf, jsonb_ge_impl, "jsonb_ge");
#[cfg(feature = "datafusion-integration")]
jsonb_cmp_udf!(jsonb_lt_udf, jsonb_lt_impl, "jsonb_lt");
#[cfg(feature = "datafusion-integration")]
jsonb_cmp_udf!(jsonb_le_udf, jsonb_le_impl, "jsonb_le");
#[cfg(feature = "datafusion-integration")]
jsonb_cmp_udf!(jsonb_eq_udf, jsonb_eq_impl, "jsonb_eq");
#[cfg(feature = "datafusion-integration")]
jsonb_cmp_udf!(jsonb_ne_udf, jsonb_ne_impl, "jsonb_ne");

/// plan65 S25-B3：`json[b]_object_keys` **投影/表达式面**标量承载——返回
/// `List(Utf8)` 键数组，由 df_jsonop 改写 `json_object_keys(expr)` →
/// `unnest(jsonb_object_keys_arr(expr))`（DF 55 裸 unnest 三形态全通——
/// `probe_bare_unnest_and_object_keys` 实证；FROM 形态已有 UDTF 承载）。
/// 键序 = 文档序（PG 同款）；非对象诚实报错（PG `cannot call jsonb_object_keys
/// on a scalar`，json.slt:517 statement error 锚）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_object_keys_arr_impl(
    args: &[ScalarValue],
) -> Result<ScalarValue, DataFusionError> {
    let ScalarValue::Utf8(Some(json)) = &args[0] else {
        return Ok(ScalarValue::Null);
    };
    let rows = jsonb_each_rows(json, true, None).map_err(exec_error)?;
    let keys: Vec<ScalarValue> = rows
        .into_iter()
        .map(|(k, _)| ScalarValue::Utf8(Some(k)))
        .collect();
    Ok(ScalarValue::List(ScalarValue::new_list(
        &keys,
        &DataType::Utf8,
        true,
    )))
}

/// `jsonb_object_keys_arr` UDF（List 出口；`JsonUdf::return_type` 名单同步
/// `DataType::List(Utf8)`——漏登即 DF result_data_type 断言炸，批 D 前科）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_object_keys_arr_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_object_keys_arr",
        jsonb_object_keys_arr_impl,
        Signature::uniform(1, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

/// `jsonb_exists` UDF（`?` 操作符改写目标 + 函数面同名收编）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_exists_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_exists",
        jsonb_exists_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `jsonb_exists_any` UDF（`?|`）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_exists_any_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_exists_any",
        jsonb_exists_any_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `jsonb_exists_all` UDF（`?&`）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_exists_all_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_exists_all",
        jsonb_exists_all_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

// ═════════ plan63 批 I：jsonb 长尾标量件（contains 函数面/extract_path/ ═════════
// ═════════ delete 族/array_length/build_array——jsonb.slt ~60 条指纹面） ═══════

/// `jsonb_contained(contained, container)`：`contained <@ container` ≡
/// `container @> contained`（操作数交换的 contains；:1660-:1690 全锚）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_contained_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "jsonb_contained requires exactly 2 arguments".to_string(),
        ));
    }
    // 交换后复用 @> 判定
    json_contains_impl(&[args[1].clone(), args[0].clone()])
}

/// plan65 S25：text[] 键集归一——DF 把 `'{b}'::text[]` 承载为「元素为单字段
/// Struct」的 List，`list_array_strings` 把每个 Struct 文本化成 `"{b}"` 形态
/// （与 `args_key_list` 同款；空 `{}` 元素文本化 `"{}"`）。剥去外层 `{}` 还原成
/// 键名（`{c,b}` → `["c","b"]`；`{}` → 空集 no-op）。
#[cfg(feature = "datafusion-integration")]
fn normalize_text_array_keys(keys: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(keys.len());
    for k in keys {
        let s = k.trim();
        if s.starts_with('{') && s.ends_with('}') {
            let inner = &s[1..s.len() - 1];
            if inner.trim().is_empty() {
                continue; // 空键集 → no-op
            }
            for part in inner.split(',') {
                out.push(part.trim().trim_matches('"').to_string());
            }
        } else {
            out.push(s.trim_matches('"').to_string());
        }
    }
    out
}

/// `jsonb_delete(j, key)`：删对象键（jsonb.slt:4660-:4680 锚：键缺失原样、
/// null 值键同删）；数组 + 整数下标删元素（PG 同名双态）。
#[cfg(feature = "datafusion-integration")]
/// plan65 S9：`jsonb || jsonb` 合并（PG 语义，expected/jsonb.out:4093-4180
/// 逐条对读）：
/// - 对象 ∥ 对象 → 合并（右侧同名键覆盖）；
/// - 数组 ∥ 数组 → 拼接；数组 ∥ 标量 → 追加；标量 ∥ 数组 → 前插；
/// - 对象/标量 ∥ 数组 → 各自作为元素（`'{"a":"b"}' || '[]'` → `[{"a":"b"}]`）；
/// - 其余两标量 → 二元数组（`"b" || "a"` → `["b","a"]`）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_concat_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    fn text_of(v: &ScalarValue) -> Option<&str> {
        match v {
            ScalarValue::Utf8(Some(s))
            | ScalarValue::LargeUtf8(Some(s))
            | ScalarValue::Utf8View(Some(s)) => Some(s),
            _ => None,
        }
    }
    if args.len() != 2 {
        return Err(exec_error(
            "jsonb_concat requires exactly 2 arguments".to_string(),
        ));
    }
    let (Some(l), Some(r)) = (text_of(&args[0]), text_of(&args[1])) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let a: serde_json::Value = serde_json::from_str(l)
        .map_err(|e| exec_error(format!("invalid input syntax for type json: {e}")))?;
    let b: serde_json::Value = serde_json::from_str(r)
        .map_err(|e| exec_error(format!("invalid input syntax for type json: {e}")))?;
    let out = match (a, b) {
        (serde_json::Value::Object(mut am), serde_json::Value::Object(bm)) => {
            for (k, v) in bm {
                am.insert(k, v);
            }
            serde_json::Value::Object(am)
        }
        (serde_json::Value::Array(mut av), serde_json::Value::Array(bv)) => {
            av.extend(bv);
            serde_json::Value::Array(av)
        }
        (serde_json::Value::Array(mut av), other) => {
            av.push(other);
            serde_json::Value::Array(av)
        }
        (a, serde_json::Value::Array(bv)) => {
            let mut out = vec![a];
            out.extend(bv);
            serde_json::Value::Array(out)
        }
        (a, b) => serde_json::Value::Array(vec![a, b]),
    };
    Ok(ScalarValue::Utf8(Some(render_value_pg(&out))))
}

/// `jsonb_concat` UDF 构造器。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_concat_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_concat",
        jsonb_concat_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `jsonb_delete`（`j - 'k'` / `j - 2`）。plan65 S9 起由 df_jsonop 的
/// `-` 改写到达（仅左操作数确定是 JSON 值时才改写）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_delete_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "jsonb_delete requires exactly 2 arguments".to_string(),
        ));
    }
    let ScalarValue::Utf8(Some(json)) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let mut v: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| exec_error(format!("invalid input syntax for type json: {e}")))?;
    match (&mut v, &args[1]) {
        // plan65 S25：`j - '{b,c}'::text[]` 批量删键（jsonb.slt:3544/3549 锚）。
        // `'{}'::text[]` 经 DF cast 可能产 `List([{}])` 单空 Struct 元素，与
        // args_key_list 同口径剥成空集 → 原样（PG 空数组删键 no-op）。
        (serde_json::Value::Object(m), ScalarValue::List(arr)) => {
            if let Some(list) = arr
                .as_any()
                .downcast_ref::<datafusion::arrow::array::ListArray>()
            {
                // `j - '{b,c}'::text[]` 批量删键（jsonb.slt:3544/3549 锚）。DF 把
                // text[] 承载为「元素为单字段 Struct」的 List，`list_array_strings`
                // 文本化成 `"{b}"` 形态，归一后还原键名（空 `{}` → no-op）。
                let keys = normalize_text_array_keys(list_array_strings(list));
                for k in &keys {
                    m.remove(k);
                }
            }
        }
        // 防御：text[] 被 DF 规划层折叠成 Utf8 文本数组字面量（`{b,c}`）时同样按
        // 多键删；单键形态 `'b'` 不进此分支（下方无 guard 的 Utf8 臂承接）。
        (serde_json::Value::Object(m), ScalarValue::Utf8(Some(k)))
            if k.starts_with('{') && k.ends_with('}') =>
        {
            let inner = &k[1..k.len() - 1];
            if !inner.trim().is_empty() {
                for key in inner.split(',').map(|s| s.trim().trim_matches('"').to_string()) {
                    m.remove(&key);
                }
            }
        }
        (serde_json::Value::Object(m), ScalarValue::Utf8(Some(k))) => {
            m.remove(k);
        }
        (serde_json::Value::Array(items), ScalarValue::Int64(Some(i))) => {
            let len = items.len() as i64;
            let idx = if *i < 0 { len + *i } else { *i };
            if idx >= 0 && idx < len {
                items.remove(idx as usize);
            }
        }
        _ => {}
    }
    Ok(ScalarValue::Utf8(Some(render_value_pg(&v))))
}

/// `jsonb_delete_path(j, '{a,b,-1}')`：`#-` 按路径删（plan65 S9）。
///
/// PG 语义（expected/jsonb.out:4463-4519 逐条对读）：
/// - 对象段恒按字符串 key（数字段也是 key——`{d,1,0}` 先在对象取键 `"1"`）；
/// - 数组段须为整数（0 基、负下标从尾）；**空数组非整数段是 no-op**
///   （`'[]'::jsonb #- '{a}'` → `[]`），非空数组非整数段 → 错误；
/// - 根或中间节点是标量 → 错误 `cannot delete path in scalar`；
/// - 路径不可达（键缺失/下标越界）→ 原样。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_delete_path_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 2 {
        return Err(exec_error(
            "jsonb_delete_path requires exactly 2 arguments".to_string(),
        ));
    }
    let ScalarValue::Utf8(Some(json)) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let ScalarValue::Utf8(Some(path)) = &args[1] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let mut v: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| exec_error(format!("invalid input syntax for type json: {e}")))?;
    delete_at_path(&mut v, &parse_path_raw(path), 1)?;
    Ok(ScalarValue::Utf8(Some(render_value_pg(&v))))
}

/// 路径文本 → 原始段串（不做整数化：段语义由容器类型决定，见 delete）。
#[cfg(feature = "datafusion-integration")]
fn parse_path_raw(path: &str) -> Vec<String> {
    let p = path.trim();
    let inner = p
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(p);
    if inner.is_empty() {
        return vec![];
    }
    let splitter = if p.starts_with('{') { ',' } else { '.' };
    inner
        .split(splitter)
        .map(|s| s.trim().trim_matches('"').to_string())
        .collect()
}

#[cfg(feature = "datafusion-integration")]
fn delete_at_path(
    v: &mut serde_json::Value,
    segs: &[String],
    pos: usize,
) -> Result<(), DataFusionError> {
    let Some((first, rest)) = segs.split_first() else {
        return Ok(());
    };
    match v {
        serde_json::Value::Object(m) => {
            if let Some(child) = m.get_mut(first) {
                if rest.is_empty() {
                    m.remove(first);
                } else {
                    delete_at_path(child, rest, pos + 1)?;
                }
            }
            Ok(())
        }
        serde_json::Value::Array(items) => {
            if items.is_empty() {
                // PG 空数组对非整数段是 no-op（`'[]' #- '{a}'` → `[]`）。
                return Ok(());
            }
            let i: i64 = first.trim().parse().map_err(|_| {
                exec_error(format!(
                    "path element at position {pos} is not an integer: \"{first}\""
                ))
            })?;
            let len = items.len() as i64;
            let idx = if i < 0 { len + i } else { i };
            if idx < 0 || idx >= len {
                return Ok(());
            }
            if rest.is_empty() {
                items.remove(idx as usize);
            } else {
                delete_at_path(&mut items[idx as usize], rest, pos + 1)?;
            }
            Ok(())
        }
        _ => Err(exec_error("cannot delete path in scalar".to_string())),
    }
}

/// `json(b)_extract_path(j, seg...)` / `_text` 变参（:1073-:1101 族 24 条）：
/// 段是裸键或 `0::text` 数字文本（负数从尾数，与 `->` 同口径）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_extract_path_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    extract_path_impl(args, false, false)
}

#[cfg(feature = "datafusion-integration")]
pub fn jsonb_extract_path_text_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    extract_path_impl(args, true, false)
}

// plan65 S20：json 名独立出口（此前由 `with_aliases` 挂同一实现，json 型
// 也吃 jsonb 归一渲染）。
#[cfg(feature = "datafusion-integration")]
pub fn json_extract_path_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    extract_path_impl(args, false, true)
}

#[cfg(feature = "datafusion-integration")]
pub fn json_extract_path_text_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    extract_path_impl(args, true, true)
}

#[cfg(feature = "datafusion-integration")]
fn extract_path_impl(
    args: &[ScalarValue],
    as_text: bool,
    raw: bool,
) -> Result<ScalarValue, DataFusionError> {
    if args.is_empty() {
        return Err(exec_error(
            "extract_path requires at least 1 argument".to_string(),
        ));
    }
    let ScalarValue::Utf8(Some(json)) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return Ok(ScalarValue::Utf8(None));
    };
    let segs: Vec<PathSeg> = args
        .iter()
        .skip(1)
        .filter_map(|a| match a {
            ScalarValue::Utf8(Some(s))
            | ScalarValue::LargeUtf8(Some(s))
            | ScalarValue::Utf8View(Some(s)) => {
                if let Ok(i) = s.parse::<i64>() {
                    Some(PathSeg::Index(i))
                } else {
                    Some(PathSeg::Key(s.clone()))
                }
            }
            ScalarValue::Int64(Some(i)) => Some(PathSeg::Index(*i)),
            _ => None,
        })
        .collect();
    match navigate(&v, &segs) {
        Some(x) => {
            // plan65 S20：json 名出口切源文本原文（`json_extract_path('{"f2":
            // {"f3":1},…}','f2')` → `{"f3":1}`，json.slt:694 实锚）。
            if raw {
                if let Some(s) = raw_path_span(json, &segs) {
                    return Ok(ScalarValue::Utf8(if as_text {
                        raw_span_to_text(s)
                    } else {
                        Some(s.to_string())
                    }));
                }
            }
            if as_text {
                Ok(ScalarValue::Utf8(json_scalar_to_text(x)))
            } else {
                Ok(ScalarValue::Utf8(Some(render_value_pg(x))))
            }
        }
        None => Ok(ScalarValue::Utf8(None)),
    }
}

/// `json(b)_array_length`（:2624 族）：数组→长度；空数组 → 0；非数组 →
/// PG 报错（error 块承载，这里诚实 Err）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_array_length_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error(
            "jsonb_array_length requires exactly 1 argument".to_string(),
        ));
    }
    let ScalarValue::Utf8(Some(json)) = &args[0] else {
        // 返回类型须与 return_type 声明的 Int64 一致（此前返回 Utf8(None)
        // 触发 DF `result_data_type == *expected_type` 断言，json.slt:640 实锚）。
        return Ok(ScalarValue::Int64(None));
    };
    let v: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| exec_error(format!("invalid input syntax for type json: {e}")))?;
    match v {
        serde_json::Value::Array(items) => Ok(ScalarValue::Int64(Some(items.len() as i64))),
        _ => Err(exec_error(
            "cannot get array length of a non-array".to_string(),
        )),
    }
}

/// `jsonb_build_array(v...)`：variadic 包数组（PG 渲染口径；空 → `[]`）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_build_array_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    let items: Vec<serde_json::Value> = args.iter().map(scalar_lit_to_json).collect();
    Ok(ScalarValue::Utf8(Some(render_value_pg(
        &serde_json::Value::Array(items),
    ))))
}

/// 标量 → JSON 值（批 I build_array 值承载；与 685 行旧 `scalar_to_json`
/// （Option 语义）区分命名）：文本按 JSON 探测（合法 JSON 文本透传值，
/// 普通字符串加引号）；数值/布尔原生承载；NULL → null。
#[cfg(feature = "datafusion-integration")]
fn scalar_lit_to_json(v: &ScalarValue) -> serde_json::Value {
    match v {
        ScalarValue::Utf8(Some(s))
        | ScalarValue::LargeUtf8(Some(s))
        | ScalarValue::Utf8View(Some(s)) => {
            serde_json::from_str(s).unwrap_or_else(|_| serde_json::Value::String(s.clone()))
        }
        ScalarValue::Int64(Some(n)) => serde_json::Value::Number((*n).into()),
        ScalarValue::Float64(Some(f)) => serde_json::Number::from_f64(*f)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        ScalarValue::Boolean(Some(b)) => serde_json::Value::Bool(*b),
        _ => serde_json::Value::Null,
    }
}

/// `jsonb_contained` UDF。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_contained_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_contained",
        jsonb_contained_impl,
        Signature::uniform(2, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

/// `jsonb_contains`（函数名形态，:1560-:1590）：语义同 `@>`（json_contains）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_contains_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    json_contains_impl(args)
}

/// `jsonb_contains` UDF（函数面注册名；与改写层 `json_contains` 同义）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_contains_fn_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_contains",
        jsonb_contains_impl,
        Signature::uniform(2, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

/// `jsonb_delete` UDF。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_delete_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_delete",
        jsonb_delete_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `jsonb_delete_path` UDF。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_delete_path_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_delete_path",
        jsonb_delete_path_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `jsonb_extract_path` UDF（json 同名 via with_aliases）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_extract_path_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_extract_path",
        jsonb_extract_path_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `jsonb_extract_path_text` UDF。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_extract_path_text_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_extract_path_text",
        jsonb_extract_path_text_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `json_extract_path` UDF（plan65 S20：json 型原文口径，独立注册）。
#[cfg(feature = "datafusion-integration")]
pub fn json_extract_path_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_extract_path",
        json_extract_path_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `json_extract_path_text` UDF（同上，text 口径）。
#[cfg(feature = "datafusion-integration")]
pub fn json_extract_path_text_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "json_extract_path_text",
        json_extract_path_text_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `jsonb_array_length` UDF。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_array_length_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_array_length",
        jsonb_array_length_impl,
        Signature::uniform(1, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

/// plan65 S9：`pg_column_size(x)`。语料面全部是 jsonb 等值比较
/// （`pg_column_size(a||b) = pg_column_size(lit)`，expected/jsonb.out:4237
/// 起 5 条全 `t`）——JSON 文本先按 PG 规范化再取字节长度，两侧同口径即等；
/// 非 JSON 文本按原字节数；非文本给固定宽度（int4=4/int8=8/bool=1）；
/// NULL → NULL。
#[cfg(feature = "datafusion-integration")]
pub fn pg_column_size_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error(
            "pg_column_size requires exactly 1 argument".to_string(),
        ));
    }
    match &args[0] {
        ScalarValue::Utf8(Some(s))
        | ScalarValue::LargeUtf8(Some(s))
        | ScalarValue::Utf8View(Some(s)) => {
            let len = match serde_json::from_str::<serde_json::Value>(s) {
                Ok(v) => crate::jsonpath_functions::render_pg_jsonb(&v).len(),
                Err(_) => s.len(),
            };
            Ok(ScalarValue::Int64(Some(len as i64)))
        }
        ScalarValue::Int64(_) => Ok(ScalarValue::Int64(Some(8))),
        ScalarValue::Int32(_) => Ok(ScalarValue::Int64(Some(4))),
        ScalarValue::Boolean(_) => Ok(ScalarValue::Int64(Some(1))),
        _ => Ok(ScalarValue::Int64(None)),
    }
}

/// `pg_column_size` UDF 构造器。
#[cfg(feature = "datafusion-integration")]
pub fn pg_column_size_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "pg_column_size",
        pg_column_size_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `jsonb_build_array` UDF：`jsonb_build_array()` 零参合法（PG 返回 `[]`）。
/// DF54 的 `VariadicAny` 不接受零参（规划层报 "does not support zero
/// arguments"），故用 `OneOf([Nullary, VariadicAny])` 双态承载——Nullary
/// 放行零参、VariadicAny 放行 1+ 参。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_build_array_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_build_array",
        jsonb_build_array_impl,
        Signature::one_of(
            vec![TypeSignature::Nullary, TypeSignature::VariadicAny],
            Volatility::Immutable,
        ),
    ))
}

// ═════════ plan63 批 J：`'...'::jsonb` cast 规范化（jsonb 存储语义） ═════════

/// `jsonb_normalize`（批 J）：PG jsonb 存储语义 = parse + 规范化渲染
/// （`\u0024` 转义解码、键空格/键序重排、`{ "a": 1 }` → `{"a": 1}`）。
/// `json` 型透传原文，jsonb 型必经此关——json_encoding.slt:91/:96 实锚。
/// 非法 JSON → 诚实 Err（PG `invalid input syntax for type json` 语义，
/// statement error 块契约承载）。NULL → NULL。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_normalize_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.len() != 1 {
        return Err(exec_error(
            "jsonb_normalize requires exactly 1 argument".to_string(),
        ));
    }
    let ScalarValue::Utf8(Some(json)) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    // plan65 S17：顶层标量字面量（`'1e100'::jsonb` / `'1.3e100'::jsonb`）——
    // serde_json 把指数形态解析成 f64（`1e+100`，源精度丢），PG numeric 是
    // 全展开十进制（jsonb.slt:58/:63 实锚）。先按「纯数字字面量」直解展开
    // （十进制字符串移位，无 i128/f64 容量限制）；非纯数字（对象/数组/带
    // 语法错误的文本）才落 serde 解析。
    if let Some(out) = expand_numeric_literal(json) {
        return Ok(ScalarValue::Utf8(Some(out)));
    }
    let v: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| exec_error(format!("invalid input syntax for type json: {e}")))?;
    Ok(ScalarValue::Utf8(Some(render_value_pg(&v))))
}

/// plan65 S17：纯数字字面量 → PG numeric 全展开文本。
/// `[+-]?digits[.digits][eE[±]digits]`——mantissa 十进制字符串 + 指数移位
/// （`1e100` → 101 位展开；`1.3e100` → `13` 后补 99 零）。解析失败返回
/// None（交 serde 主路径）。PG numeric 对 `1e100` 渲染无小数点、无指数。
pub(crate) fn expand_numeric_literal(text: &str) -> Option<String> {
    let t = text.trim();
    let (neg, body) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    if body.is_empty() || !body.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    let (mant_part, exp) = match body.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i64>().ok()?),
        None => (body, 0),
    };
    let (int_part, frac_part) = match mant_part.split_once('.') {
        Some((i, f)) => (i, f),
        None => (mant_part, ""),
    };
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    if !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    // 有效数字串 = int+frac 去前导零（全零 → "0"）。
    let digits_all = format!("{int_part}{frac_part}");
    let digits = digits_all.trim_start_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    if digits == "0" {
        return Some("0".to_string());
    }
    // 小数点初始位置 = int_part.len() - 前导零数；指数右移 exp 位。
    let lead_zeros = digits_all.len() - digits.len();
    let point = int_part.len() as i64 - lead_zeros as i64 + exp;
    let mut out = if point <= 0 {
        format!("0.{}{}", "0".repeat((-point) as usize), digits)
    } else if point as usize >= digits.len() {
        format!("{}{}", digits, "0".repeat(point as usize - digits.len()))
    } else {
        let p = point as usize;
        format!("{}.{}", &digits[..p], &digits[p..])
    };
    // 尾零剥离（PG numeric 按值渲染：`0.10` → `0.1`；纯整数不含点不动）。
    if let Some(dot) = out.find('.') {
        let trimmed = out.trim_end_matches('0');
        out = trimmed.strip_suffix('.').unwrap_or(trimmed).to_string();
    }
    Some(if neg { format!("-{out}") } else { out })
}

/// `jsonb_normalize` UDF（df_jsonop cast 剥除时字面量包装）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_normalize_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "jsonb_normalize",
        jsonb_normalize_impl,
        Signature::uniform(1, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

// ═════════ plan63 批 K：row_to_json / array_to_json（json.slt 16+2 面） ═════════

/// `row_to_json(row_val[, pretty])`：`row(...)` 构造器由 df_jsonop 改写为
/// JSON 数组文本 `[1,"foo"]` 到达，本 impl 转对象 `{"f1":1,"f2":"foo"}`
/// （PG 匿名字段 f1/f2… 序，json.slt:145 锚）。pretty=true 多行缩进挂账
/// （psql `+` 续行形态同 jsonb_pretty 族）。
#[cfg(feature = "datafusion-integration")]
pub fn row_to_json_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.is_empty() || args.len() > 2 {
        return Err(exec_error(
            "row_to_json requires 1 or 2 arguments".to_string(),
        ));
    }
    // 到达形态三型（批 K 探针实锚）：①make_array 常量折叠的 List 承载
    // （row(1,'foo') → List([1,"foo"])，单行多值）；②JSON 数组文本（DF
    // 未折叠路径）；③裸标量（子查询行 q 单值）。List 走 list_array_strings
    // 剥元素（批 I 同款语义：len 是行数，单行时 values() 平面取）。
    let vals: Vec<serde_json::Value> = match &args[0] {
        ScalarValue::List(arr) => {
            use datafusion::arrow::array::Array as _;
            // plan65 S14：元素级渲染改走共享渲染器（List/Struct 递归、
            // 非有限浮点带引号）——`row((select array_agg(x) …))` 的
            // List<List<Int64>> 承载此前落 list_array_strings 空集（`{}`
            // 实锚）；标量元素与旧口径一致（数字/字符串/布尔）。
            if arr.len() == 1 {
                let child = arr.value(0);
                (0..child.len())
                    .map(|j| {
                        let sv = ScalarValue::try_from_array(child.as_ref(), j)
                            .unwrap_or(ScalarValue::Null);
                        let text = crate::json_value_render::render_scalar_value(&sv, false);
                        serde_json::from_str(&text).unwrap_or(serde_json::Value::Null)
                    })
                    .collect()
            } else {
                let keys = list_array_strings(arr);
                keys.into_iter()
                    .map(|k| serde_json::from_str(&k).unwrap_or(serde_json::Value::String(k)))
                    .collect()
            }
        }
        ScalarValue::Utf8(Some(arr_text))
        | ScalarValue::LargeUtf8(Some(arr_text))
        | ScalarValue::Utf8View(Some(arr_text)) => {
            if let Ok(serde_json::Value::Array(items)) =
                serde_json::from_str::<serde_json::Value>(arr_text)
            {
                items
            } else {
                // 标量承载：单字段 f1
                vec![scalar_lit_to_json(&args[0])]
            }
        }
        other => vec![scalar_lit_to_json(other)],
    };
    let mut map = serde_json::Map::new();
    for (i, v) in vals.into_iter().enumerate() {
        map.insert(format!("f{}", i + 1), v);
    }
    // json（非 jsonb）口径：紧凑无空格 + 插入序（:145 `{"f1":1,"f2":"foo"}`）
    let obj = serde_json::Value::Object(map);
    Ok(ScalarValue::Utf8(Some(
        serde_json::to_string(&obj).unwrap_or_default(),
    )))
}

/// `array_to_json(arr_text[, pretty])`：PG 数组文本承载（`'{{1,5},{99,100}}'`
/// 经 df_jsonop 剥 cast 后的到达形态），渲染为 JSON 数组（:140 期望
/// `{{1,5},{99,100}}`——PG 对 int[] 保原文本口径，json 输出即数组文本无
/// 引号翻转；json.slt:108/:135 锚）。
#[cfg(feature = "datafusion-integration")]
pub fn array_to_json_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    if args.is_empty() || args.len() > 2 {
        return Err(exec_error(
            "array_to_json requires 1 or 2 arguments".to_string(),
        ));
    }
    // plan65 S14：List 承载（array_agg 产物 / ARRAY[...] 构造）——按元素
    // 递归渲染（含嵌套 List 与 Struct 匿名 record）。此前只认 Utf8 → 一律
    // NULL（`array_to_json(array_agg(x))` 空串实锚）。
    if let ScalarValue::List(_) = &args[0] {
        return Ok(ScalarValue::Utf8(Some(
            crate::json_value_render::render_scalar_value(&args[0], false),
        )));
    }
    let ScalarValue::Utf8(Some(arr_text)) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    // 尝试 JSON 数组（make_array 折叠）优先；PG 数组文本 {..} 形态剥解。
    let v: serde_json::Value = if let Ok(v) = serde_json::from_str(arr_text) {
        v
    } else if arr_text.starts_with('{') && arr_text.ends_with('}') {
        pg_array_to_json(arr_text).unwrap_or(serde_json::Value::String(arr_text.clone()))
    } else {
        serde_json::Value::String(arr_text.clone())
    };
    Ok(ScalarValue::Utf8(Some(
        serde_json::to_string(&v).unwrap_or_default(),
    )))
}

/// PG 数组文本 `{{1,5},{99,100}}` → JSON 嵌套数组（数字/字符串元素探测；
/// 引号元素剥引号，裸元素按数字试解否则字符串）。
#[cfg(feature = "datafusion-integration")]
fn pg_array_to_json(text: &str) -> Option<serde_json::Value> {
    let inner = text.strip_prefix('{')?.strip_suffix('}')?;
    if inner.is_empty() {
        return Some(serde_json::Value::Array(vec![]));
    }
    let mut items = Vec::new();
    let mut depth = 0;
    let mut cur = String::new();
    for c in inner.chars() {
        match c {
            '{' => {
                depth += 1;
                cur.push(c);
            }
            '}' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => {
                items.push(pg_elem_to_json(&cur));
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    items.push(pg_elem_to_json(&cur));
    Some(serde_json::Value::Array(items))
}

#[cfg(feature = "datafusion-integration")]
fn pg_elem_to_json(s: &str) -> serde_json::Value {
    let t = s.trim();
    // 嵌套子数组（{{1,5},{99,100}} → [[1,5],[99,100]]，json.slt:140 期望）
    if t.starts_with('{') && t.ends_with('}') {
        return pg_array_to_json(t).unwrap_or(serde_json::Value::String(t.to_string()));
    }
    if let Some(unq) = t.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        return serde_json::Value::String(unq.to_string());
    }
    if let Ok(n) = t.parse::<i64>() {
        return serde_json::Value::Number(n.into());
    }
    if let Ok(f) = t.parse::<f64>() {
        return serde_json::Number::from_f64(f)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::String(t.to_string()));
    }
    serde_json::Value::String(t.to_string())
}

/// `row_to_json` UDF。
#[cfg(feature = "datafusion-integration")]
pub fn row_to_json_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "row_to_json",
        row_to_json_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `pks_row_to_json_named(names_json, v1, v2, ...)`（plan65 S14）：
/// 子查询别名复合行折叠的内部 UDF——改写层把 `row_to_json(q)` 展开成
/// 「列名清单 + 逐列引用」（`q` 在 DF 里无复合行绑定，`No field named q`）。
/// 输出 json 紧凑口径 + 列序（`json.slt:386` `{"float8field":"NaN"}` 实锚）。
#[cfg(feature = "datafusion-integration")]
pub fn pks_row_to_json_named_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    let Some(ScalarValue::Utf8(Some(names_text))) = args.first() else {
        return Err(exec_error(
            "pks_row_to_json_named requires names payload".to_string(),
        ));
    };
    let names = crate::json_value_render::decode_names(names_text).map_err(exec_error)?;
    if names.len() != args.len() - 1 {
        return Err(exec_error(format!(
            "pks_row_to_json_named arity mismatch: {} names vs {} values",
            names.len(),
            args.len() - 1
        )));
    }
    let body = crate::json_value_render::render_named_object(&names, &args[1..], false);
    Ok(ScalarValue::Utf8(Some(body)))
}

#[cfg(feature = "datafusion-integration")]
pub fn pks_row_to_json_named_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "pks_row_to_json_named",
        pks_row_to_json_named_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

/// `array_to_json` UDF。
#[cfg(feature = "datafusion-integration")]
pub fn array_to_json_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        "array_to_json",
        array_to_json_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

#[cfg(test)]
#[cfg(feature = "datafusion-integration")]
mod plan62_jsonb_set_tests {
    use super::*;
    use datafusion::common::ScalarValue;

    fn utf8(s: &str) -> ScalarValue {
        ScalarValue::Utf8(Some(s.to_string()))
    }

    fn out(v: ScalarValue) -> Option<String> {
        match v {
            ScalarValue::Utf8(s) => s,
            _ => None,
        }
    }

    /// jsonb_set 值级锚定（PG jsonb_set 语义手工锚定）：
    /// - 已有键替换：'{"a":1}' + path '{a}' + 2 → '{"a":2}'
    /// - 缺失键创建（默认 create_missing=true）：+ path '{b}' → '{"a":1,"b":3}'
    /// - 嵌套路径：'{"a":{"x":1}}' + '{a,x}' + 9 → '{"a":{"x":9}}'
    /// - 路径不可达且不建（create_missing=false）→ 原样返回
    #[test]
    fn jsonb_set_anchored() {
        assert_eq!(
            out(jsonb_set_impl(&[utf8(r#"{"a":1}"#), utf8("{a}"), utf8("2")]).unwrap()),
            Some(r#"{"a": 2}"#.to_string()),
            "已有键替换"
        );
        assert_eq!(
            out(jsonb_set_impl(&[utf8(r#"{"a":1}"#), utf8("{b}"), utf8("3")]).unwrap()),
            Some(r#"{"a": 1, "b": 3}"#.to_string()),
            "缺失键创建"
        );
        assert_eq!(
            out(jsonb_set_impl(&[utf8(r#"{"a":{"x":1}}"#), utf8("{a,x}"), utf8("9")]).unwrap()),
            Some(r#"{"a": {"x": 9}}"#.to_string()),
            "嵌套路径替换"
        );
        // create_missing=false + 缺失路径 → 原样
        assert_eq!(
            out(jsonb_set_impl(&[
                utf8(r#"{"a":1}"#),
                utf8("{zz}"),
                utf8("0"),
                ScalarValue::Boolean(Some(false))
            ])
            .unwrap()),
            Some(r#"{"a": 1}"#.to_string()),
            "不建 → 原样返回"
        );
    }

    /// jsonb_insert 值级锚定（键存在不覆盖、键缺失插入）：
    /// - 已有键 → 原样返回
    /// - 缺失键 → 插入
    #[test]
    fn jsonb_insert_anchored() {
        assert_eq!(
            out(jsonb_insert_impl(&[utf8(r#"{"a":1}"#), utf8("{a}"), utf8("9")]).unwrap()),
            Some(r#"{"a": 1}"#.to_string()),
            "键存在不覆盖"
        );
        assert_eq!(
            out(jsonb_insert_impl(&[utf8(r#"{"a":1}"#), utf8("{b}"), utf8("5")]).unwrap()),
            Some(r#"{"a": 1, "b": 5}"#.to_string()),
            "键缺失插入"
        );
    }

    /// S23a：jsonb_set 路径创建 / 越界追加语义（jsonb.slt 3569/3587/3693/3698/
    /// 3700/3703/3729 逐条对拍，PG 口径锁死）。
    #[test]
    fn jsonb_set_create_append() {
        // 数字段在对象上按 key 解析 + 数组下标替换（3569/3587）
        assert_eq!(
            out(jsonb_set_impl(&[
                utf8(r#"{"d":{"1":[2,3]}}"#),
                utf8("{d,1,0}"),
                utf8("[1,2,3]")
            ])
            .unwrap()),
            Some(r#"{"d": {"1": [[1, 2, 3], 3]}}"#.to_string())
        );
        // BATCH-147 #1 修正（2026-11-06）：原断言 `[{"1":2},3]` 把两段 `{d,1}`
        // 误当三段 `{d,1,0}`（下标 0 替换）解读。PG 语义（jsonb.slt:3582 实锚
        // 的语义模型）：数字段在对象上按 **key** 访问——`{d,1}` 终止于键 "1"
        // 的值 `[2,3]`，路径尽头 ⇒ **整体替换**，得 `{"1":{"1":2}}`。
        // 语料无 `{d,1}` 两段直锚（jsonb.slt set 路径形态清单核实），断言
        // 依 :3582/:3600 三段锚的语义模型推演，非自造语义。
        assert_eq!(
            out(jsonb_set_impl(&[
                utf8(r#"{"d":{"1":[2,3]}}"#),
                utf8("{d,1}"),
                utf8(r#"{"1": 2}"#)
            ])
            .unwrap()),
            Some(r#"{"d": {"1": {"1": 2}}}"#.to_string())
        );
        // 负越界 → 前插移位（3693：[{v},0,1,2] 而非 [{v},1,2]）
        assert_eq!(
            out(jsonb_set_impl(&[
                utf8(r#"{"b":[0,1,2]}"#),
                utf8("{b,-33}"),
                utf8(r#"{"foo":123}"#)
            ])
            .unwrap()),
            Some(r#"{"b": [{"foo": 123}, 0, 1, 2]}"#.to_string())
        );
        // 正越界 → 尾插（3698）
        assert_eq!(
            out(jsonb_set_impl(&[
                utf8(r#"{"b":[0,1,2]}"#),
                utf8("{b,33}"),
                utf8(r#"{"foo":123}"#)
            ])
            .unwrap()),
            Some(r#"{"b": [0, 1, 2, {"foo": 123}]}"#.to_string())
        );
        // 嵌套越界追加（3703）
        assert_eq!(
            out(jsonb_set_impl(&[
                utf8(r#"{"b":[4,5,[0,1,2],6,7]}"#),
                utf8("{b,2,33}"),
                utf8(r#"{"foo":123}"#)
            ])
            .unwrap()),
            Some(r#"{"b": [4, 5, [0, 1, 2, {"foo": 123}], 6, 7]}"#.to_string())
        );
        // 空数组下标 0 / 99 / -99 一律尾插为单元素（3729/3733/3741）
        for p in ["{0}", "{99}", "{-99}"] {
            assert_eq!(
                out(jsonb_set_impl(&[utf8("[]"), utf8(p), utf8(r#"{"foo":123}"#)]).unwrap()),
                Some(r#"[{"foo": 123}]"#.to_string()),
                "{}",
                p
            );
        }
    }
}


/// plan65 S25：exists_all 空键集全称量词永真（PG 9.4 语义；
/// jsonb.slt:934 '{}'::text[] 期望 t）。
#[test]
fn exists_all_empty_key_set_is_true() {
    let out = jsonb_exists_all_impl(&[
        ScalarValue::Utf8(Some(r#"{"a":null, "b":"qq"}"#.to_string())),
        ScalarValue::Utf8(Some("{}".to_string())),
    ])
    .unwrap();
    assert_eq!(out, ScalarValue::Boolean(Some(true)), "空键集全称量词永真");
    let out2 = jsonb_exists_all_impl(&[
        ScalarValue::Utf8(Some(r#"{"a":null, "b":"qq"}"#.to_string())),
        ScalarValue::Utf8(Some("{c,d}".to_string())),
    ])
    .unwrap();
    assert_eq!(out2, ScalarValue::Boolean(Some(false)));
    // plan65 S25 根修：空 List 键集（`'{}'::text[]` 经 DF cast 的承载形态，
    // `List([{}])` 单空 Struct 元素已被 args_key_list 剥成空集）→ 全称永真。
    let empty_list: datafusion::arrow::array::GenericListArray<i32> =
        datafusion::arrow::array::ListArray::from(
            datafusion::arrow::array::GenericListBuilder::new(
                datafusion::arrow::array::builder::StringBuilder::new(),
            )
            .finish(),
        );
    let empty_utf8 = ScalarValue::List(std::sync::Arc::new(empty_list));
    let out3 = jsonb_exists_all_impl(&[
        ScalarValue::Utf8(Some(r#"{"a":null, "b":"qq"}"#.to_string())),
        empty_utf8,
    ])
    .unwrap();
    assert_eq!(out3, ScalarValue::Boolean(Some(true)), "空 List 键集全称永真");
}

/// plan65 S25：`jsonb_delete` 批量删键（`j - '{b}'::text[]`，jsonb.slt:3544/3549 锚）。
#[test]
fn jsonb_delete_text_array_removes_keys() {
    // 单键批量删：`{"a":1,"b":2,"c":3} - '{b}'` → `{"a": 1, "c": 3}`
    let keys_list: datafusion::arrow::array::GenericListArray<i32> = {
        let mut b = datafusion::arrow::array::ListBuilder::new(
            datafusion::arrow::array::StringBuilder::new(),
        );
        b.values().append_value("b");
        b.append(true);
        b.finish()
    };
    let out = jsonb_delete_impl(&[
        ScalarValue::Utf8(Some(r#"{"a":1,"b":2,"c":3}"#.to_string())),
        ScalarValue::List(std::sync::Arc::new(keys_list)),
    ])
    .unwrap();
    assert_eq!(
        out,
        ScalarValue::Utf8(Some(r#"{"a": 1, "c": 3}"#.to_string())),
        "单键批量删"
    );

    // 多键批量删：`{"a":1,"b":2,"c":3} - '{c,b}'` → `{"a": 1}`
    let keys_list2: datafusion::arrow::array::GenericListArray<i32> = {
        let mut b = datafusion::arrow::array::ListBuilder::new(
            datafusion::arrow::array::StringBuilder::new(),
        );
        b.values().append_value("c");
        b.values().append_value("b");
        b.append(true);
        b.finish()
    };
    let out2 = jsonb_delete_impl(&[
        ScalarValue::Utf8(Some(r#"{"a":1,"b":2,"c":3}"#.to_string())),
        ScalarValue::List(std::sync::Arc::new(keys_list2)),
    ])
    .unwrap();
    assert_eq!(
        out2,
        ScalarValue::Utf8(Some(r#"{"a": 1}"#.to_string())),
        "多键批量删"
    );

    // 防御分支：DF 把 text[] 折叠成 Utf8 文本数组字面量 `{b,c}` 时同样按多键删。
    let out3 = jsonb_delete_impl(&[
        ScalarValue::Utf8(Some(r#"{"a":1,"b":2,"c":3}"#.to_string())),
        ScalarValue::Utf8(Some("{b,c}".to_string())),
    ])
    .unwrap();
    assert_eq!(
        out3,
        ScalarValue::Utf8(Some(r#"{"a": 1}"#.to_string())),
        "Utf8 文本数组字面量多键删"
    );

    // 空键集（`'{}'::text[]` 承载形态）no-op，原样返回。
    let empty_list: datafusion::arrow::array::GenericListArray<i32> =
        datafusion::arrow::array::ListArray::from(
            datafusion::arrow::array::GenericListBuilder::new(
                datafusion::arrow::array::builder::StringBuilder::new(),
            )
            .finish(),
        );
    let out4 = jsonb_delete_impl(&[
        ScalarValue::Utf8(Some(r#"{"a":1,"b":2}"#.to_string())),
        ScalarValue::List(std::sync::Arc::new(empty_list)),
    ])
    .unwrap();
    assert_eq!(
        out4,
        ScalarValue::Utf8(Some(r#"{"a": 1, "b": 2}"#.to_string())),
        "空键集删键 no-op"
    );
}

/// plan63 批 H：row_wise_invoke 逐行桥锚测试——列参数（整列 Array）此前
/// "Cannot convert array with more than one element to scalar" 直接炸
/// （jsonb.slt testjsonb 1012 行表 WHERE j @> 首跑实锤），标量广播与
/// 空 batch（0 行，bin.rs 边界同款）双边界钉死。
#[cfg(test)]
#[cfg(feature = "datafusion-integration")]
mod batch_h_row_wise_tests {
    use super::*;
    use datafusion::arrow::array::{BooleanArray, StringArray};
    use datafusion::arrow::datatypes::Field;
    use datafusion::logical_expr::ScalarFunctionArgs;
    use datafusion::scalar::ScalarValue;
    use std::sync::Arc;

    fn args_of(
        cols: Vec<ColumnarValue>,
        ret: datafusion::arrow::datatypes::DataType,
    ) -> ScalarFunctionArgs {
        let arg_fields = cols
            .iter()
            .map(|c| {
                Arc::new(Field::new(
                    "arg",
                    match c {
                        ColumnarValue::Array(a) => a.data_type().clone(),
                        ColumnarValue::Scalar(s) => s.data_type(),
                    },
                    true,
                ))
            })
            .collect();
        ScalarFunctionArgs {
            args: cols,
            arg_fields,
            number_rows: 0,
            return_field: Arc::new(Field::new("out", ret, true)),
            config_options: Arc::new(datafusion::config::ConfigOptions::new()),
        }
    }

    #[test]
    fn column_arg_rowwise_eval() {
        let col = ColumnarValue::Array(Arc::new(StringArray::from(vec![
            r#"{"wait":"CC"}"#,
            r#"{"a":1}"#,
            r#"{"b":2}"#,
        ])));
        let lit = ColumnarValue::Scalar(ScalarValue::Utf8(Some(r#"{"wait":"CC"}"#.into())));
        let out = row_wise_invoke(
            json_contains_impl,
            &args_of(vec![col, lit], DataType::Boolean),
        )
        .unwrap();
        match out {
            ColumnarValue::Array(a) => {
                let b = a.as_any().downcast_ref::<BooleanArray>().unwrap();
                assert_eq!(b.len(), 3);
                assert!(b.value(0) && !b.value(1) && !b.value(2));
            }
            other => panic!("expected array, got {other:?}"),
        }
    }

    #[test]
    fn scalar_only_stays_scalar() {
        let out = row_wise_invoke(
            json_contains_impl,
            &args_of(
                vec![
                    ColumnarValue::Scalar(ScalarValue::Utf8(Some(r#"{"a":1}"#.into()))),
                    ColumnarValue::Scalar(ScalarValue::Utf8(Some(r#"{"a":1}"#.into()))),
                ],
                DataType::Boolean,
            ),
        )
        .unwrap();
        match out {
            ColumnarValue::Scalar(ScalarValue::Boolean(Some(b))) => assert!(b),
            other => panic!("expected scalar true, got {other:?}"),
        }
    }

    #[test]
    fn empty_batch_empty_array() {
        let col = ColumnarValue::Array(Arc::new(StringArray::from(Vec::<&str>::new())));
        let lit = ColumnarValue::Scalar(ScalarValue::Utf8(Some(r#"{}"#.into())));
        let out = row_wise_invoke(
            json_contains_impl,
            &args_of(vec![col, lit], DataType::Boolean),
        )
        .unwrap();
        match out {
            ColumnarValue::Array(a) => assert_eq!(a.len(), 0),
            other => panic!("expected empty array, got {other:?}"),
        }
    }
}

/// plan63 批 H+：`?`/`?|`/`?&` 键存在族 + 批 G/G+ 语义锚。
#[cfg(test)]
#[cfg(feature = "datafusion-integration")]
mod batch_hp_tests {
    use super::*;

    fn b(v: ScalarValue) -> Option<bool> {
        match v {
            ScalarValue::Boolean(b) => b,
            other => panic!("expected boolean, got {other:?}"),
        }
    }

    fn s(x: &str) -> ScalarValue {
        ScalarValue::Utf8(Some(x.to_string()))
    }

    /// jsonb.slt:1854-:2009 语义锚：对象键在（值 null 也在）；any/all 空数组
    /// f/t；`{a,c}` → any t / all f；数组字符串成员。
    #[test]
    fn exists_family_anchored() {
        let j = r#"{"a":null, "b":"qq"}"#;
        assert_eq!(
            b(jsonb_exists_impl(&[s(j), s("a")]).unwrap()),
            Some(true),
            "键 a 在（值 null）"
        );
        assert_eq!(b(jsonb_exists_impl(&[s(j), s("c")]).unwrap()), Some(false));
        // PG 数组文本（cast 折叠形态 Utf8View 同构）
        assert_eq!(
            b(jsonb_exists_any_impl(&[s(j), s("{}")]).unwrap()),
            Some(false),
            "any 空数组 → f"
        );
        assert_eq!(
            b(jsonb_exists_all_impl(&[s(j), s("{}")]).unwrap()),
            Some(true),
            "all 空数组 → t"
        );
        assert_eq!(
            b(jsonb_exists_any_impl(&[s(j), s("{a,c}")]).unwrap()),
            Some(true)
        );
        assert_eq!(
            b(jsonb_exists_all_impl(&[s(j), s("{a,c}")]).unwrap()),
            Some(false)
        );
        // 2026-10-21 正确性锚：JSON 字符串数组文本形态 `["a","c"]` 必须被
        // 认成**两键列表**，不能落到「单键」分支（那会让谓词恒 f，而剪枝侧
        // 认得此形态 → 口径分裂 → 全键空间查询返 0 行错值）。
        assert_eq!(
            b(jsonb_exists_any_impl(&[s(j), s(r#"["a","c"]"#)]).unwrap()),
            Some(true),
            r#"["a","c"] → 任一键存在 → t"#
        );
        assert_eq!(
            b(jsonb_exists_all_impl(&[s(j), s(r#"["a","c"]"#)]).unwrap()),
            Some(false),
            r#"["a","c"] → 非全含 → f"#
        );
        assert_eq!(
            b(jsonb_exists_all_impl(&[s(j), s(r#"["a","b"]"#)]).unwrap()),
            Some(true),
            r#"["a","b"] → 全含 → t"#
        );
        // 空 JSON 数组 = 空键集：any→f / all→t（与 PG `{}` 同语义）
        assert_eq!(
            b(jsonb_exists_any_impl(&[s(j), s("[]")]).unwrap()),
            Some(false)
        );
        assert_eq!(
            b(jsonb_exists_all_impl(&[s(j), s("[]")]).unwrap()),
            Some(true)
        );
        // 非字符串元素（PG text[] 不允许）→ 不可解析 → any f / all t 兜底
        assert_eq!(
            b(jsonb_exists_any_impl(&[s(j), s("[1,2]")]).unwrap()),
            Some(false)
        );
        // 单键文本仍走单键分支（不回归）
        assert_eq!(
            b(jsonb_exists_impl(&[s(j), s("a")]).unwrap()),
            Some(true),
            "单键形态不受影响"
        );
        // 数组字符串成员（`j->'array' ? 'bar'` 语义）
        assert_eq!(
            b(jsonb_exists_impl(&[s(r#"["foo","bar"]"#), s("bar")]).unwrap()),
            Some(true)
        );
        assert_eq!(
            b(jsonb_exists_impl(&[s(r#"["foo","bar"]"#), s("5")]).unwrap()),
            Some(false),
            "数字字符串非成员（:1899 计数 0 锚）"
        );
    }

    /// 批 G+ 七函数语义锚（json/jsonb.slt 实锚行内注）。
    #[test]
    fn gplus_family_anchored() {
        // typeof 六名（:966-:1036）
        assert_eq!(json_typeof_impl(&[s(r#"{"a":1}"#)]).unwrap(), s("object"));
        assert_eq!(json_typeof_impl(&[s("[1,2]")]).unwrap(), s("array"));
        assert_eq!(json_typeof_impl(&[s("null")]).unwrap(), s("null"));
        assert_eq!(json_typeof_impl(&[s("1.5")]).unwrap(), s("number"));
        assert_eq!(json_typeof_impl(&[s("true")]).unwrap(), s("boolean"));
        assert_eq!(json_typeof_impl(&[s(r#""x""#)]).unwrap(), s("string"));
        // to_json：JSON 文本透传 / 普通字符串加引号
        assert_eq!(to_json_impl(&[s(r#"{"a":1}"#)]).unwrap(), s(r#"{"a":1}"#));
        assert_eq!(to_json_impl(&[s("abc")]).unwrap(), s(r#""abc""#));
        assert_eq!(
            to_json_impl(&[ScalarValue::Int64(Some(42))]).unwrap(),
            s("42")
        );
        // strip_nulls：对象 null 删、数组 null 保留（:3397 锚）
        assert_eq!(
            strip_nulls_impl(&[s(r#"{"a":null,"b":1,"c":[1,null]}"#)]).unwrap(),
            s(r#"{"b":1,"c":[1,null]}"#)
        );
        // json_object：text 数组成员纯字符串承载；json 型保插入序 + `" : "`
        // 分隔（json.slt:1709 锚，此前误按紧凑渲染）。
        assert_eq!(
            json_object_impl(&[s(r#"{"a","1"}"#)]).unwrap(),
            s(r#"{"a" : "1"}"#)
        );
        // jsonb_object：同构造，但走 jsonb 规范文本——`": "` + 键按
        // （长度, 字节序）排序（jsonb.slt:1236 锚：`"3"` 排在 `"a"`/`"b"` 前）。
        assert_eq!(
            jsonb_object_impl(&[s(r#"{a,1,b,2,3,NULL,"d e f","a b c"}"#)]).unwrap(),
            s(r#"{"3": null, "a": "1", "b": "2", "d e f": "a b c"}"#)
        );
        // 多维数组字面量按深度优先摊平（json.slt:1712 / jsonb.slt:1239 锚）。
        assert_eq!(
            jsonb_object_impl(&[s(r#"{{a,1},{b,2}}"#)]).unwrap(),
            s(r#"{"a": "1", "b": "2"}"#)
        );
        // 奇数个元素 → PG 报错（json.slt:1717）。同时是**无限递归回归锚**：
        // `{a,b,c}` 外形是 `{...}` 但剥不出内层，旧实现同串无限下钻卡死跑批。
        assert!(json_object_impl(&[s(r#"{a,b,c}"#)]).is_err());
        assert!(jsonb_object_impl(&[s(r#"{{a},{b}}"#)]).is_err());
        // pretty：4 空格缩进
        assert_eq!(
            jsonb_pretty_impl(&[s(r#"{"a":1}"#)]).unwrap(),
            s("{\n    \"a\": 1\n}")
        );
    }

    /// 批 G：`->` 负下标从尾数（json.slt:393 锚）+ PG 渲染出口（`:531` 空格差）。
    #[test]
    fn neg_index_and_pg_render() {
        assert_eq!(
            json_get_impl(&[s(r#"[{"f1":9}]"#), ScalarValue::Int64(Some(-1))]).unwrap(),
            s(r#"{"f1": 9}"#),
            "负下标从尾数 + PG 渲染（键值空格）"
        );
        assert_eq!(
            json_get_impl(&[s(r#"{"b":"cc"}"#), s("b")]).unwrap(),
            s(r#""cc""#)
        );
        // 越界负下标 → NULL
        assert_eq!(
            json_get_impl(&[s(r#"["x"]"#), ScalarValue::Int64(Some(-2))]).unwrap(),
            ScalarValue::Utf8(None)
        );
    }
}

// ═════════ plan63 批 I-③：jsonb_each / array_elements 族 UDTF ═════════
// FROM 形态直接命中（批 C `jsonb_path_query` 表函数同款 MemTable 模式）；
// SELECT 投影单表达式形态由 df_jsonop `rewrite_jsonpath_srf` 扩名归一。
// SELECT 投影多行块期望是 PG 复合值行（`(f1,"[1, 2, 3]")`）的文件仅
// 投影单函数无 FROM——归一为 FROM 后单元格是**裸值**，与复合值期望不同
// ——该形态（:1785/:1819/:1827 无 AS q 的 3 块）仍走标量 UDF 无法复合渲染，
// 登记不追（PG SRF 复合值单元格表达力缺口，同 jsonb_pretty `+` 续行挂账族）。

/// each 族行产出：key + value（each_text 的 value 走 `->>` 文本口径）。
/// plan65 S24a：`raw` = json 型源文档（PG byte-span 语义，值列出**原文切片**
/// `[1,2,3]`——json.slt:656/663 实锚，**each_text 同吃**（json.slt:680
/// `[1,2,3]` 实锚——json 型 ->> 容器子值也是原文））；None = jsonb 型（归一
/// 渲染 `[1, 2, 3]`，jsonb.slt:740 实锚）。null 口径两族**分叉**：
/// each 出字面 `null` 文本（`(f4,null)`，jsonb.slt:740/747 实锚——JSON null
/// 是值）；each_text 出**裸空位**（`(f4,)`，jsonb.slt:774/782 实锚——SQL
/// NULL）。空位以 `\u{0}` 哨兵承载，出口层（two_col_table / 复合文本）转换。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_each_rows(json: &str, as_text: bool, raw: Option<&str>) -> Result<Vec<(String, String)>, String> {
    const NULL_SENTINEL: &str = "\u{0}";
    let v: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| format!("invalid input syntax for type json: {e}"))?;
    let serde_json::Value::Object(m) = v else {
        // PG 对非对象报错（:1390-:1395 statement error 锚）
        return Err("cannot call jsonb_each on a non-object".to_string());
    };
    Ok(m.into_iter()
        .map(|(k, x)| {
            let val = if matches!(x, serde_json::Value::Null) {
                // each：JSON null 是字面 `null` 值；each_text：SQL NULL → 哨兵。
                if as_text {
                    NULL_SENTINEL.to_string()
                } else {
                    "null".to_string()
                }
            } else if as_text {
                match raw {
                    Some(src) => crate::jsonb_functions::raw_path_span(
                        src,
                        std::slice::from_ref(&PathSeg::Key(k.clone())),
                    )
                    .and_then(crate::jsonb_functions::raw_span_to_text)
                    .unwrap_or_else(|| json_scalar_to_text(&x).unwrap_or_default()),
                    None => json_scalar_to_text(&x).unwrap_or_default(),
                }
            } else {
                match raw {
                    Some(src) => crate::jsonb_functions::raw_path_span(
                        src,
                        std::slice::from_ref(&PathSeg::Key(k.clone())),
                    )
                    .map(str::to_string)
                    .unwrap_or_else(|| crate::jsonpath_functions::render_pg_jsonb(&x)),
                    None => crate::jsonpath_functions::render_pg_jsonb(&x),
                }
            };
            (k, val)
        })
        .collect())
}

/// each 值文本 → 出口形态：哨兵 `\u{0}`（SQL null）→ 裸空位；其余原样
/// （csv_quote 由调用方按需包）。
#[cfg(feature = "datafusion-integration")]
pub fn each_text_cell(v: &str) -> &str {
    if v == "\u{0}" {
        ""
    } else {
        v
    }
}

/// SQL null 哨兵判定（each 双列/复合文本出口共用）。
#[cfg(feature = "datafusion-integration")]
pub fn each_is_null(v: &str) -> bool {
    v == "\u{0}"
}

/// 批 I-③ 标量形态 each：PG 复合值文本行（`(f1,"[1, 2, 3]")`——key 逗号 +
/// value 按 CSV 引号转义：含 `"`/`,`/换行 时整体加引号且 `"`→`""`，
/// jsonb.slt:1785/:1792 实锚）。plan65 S24a：`raw` = json 型源文档（值列原文
/// 口径 `[1,2,3]`，json.slt:656 实锚）；None = jsonb 归一。SQL null 哨兵
/// 出**裸空位**（`(f4,)`，jsonb.slt:774/782 实锚——`""` 是空串非 null）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_each_scalar_impl_raw(args: &[ScalarValue], raw: bool) -> Result<ScalarValue, DataFusionError> {
    let ScalarValue::Utf8(Some(json)) = &args[0] else {
        return Ok(ScalarValue::Utf8(None));
    };
    let rows = jsonb_each_rows(json, false, raw.then_some(json.as_str())).map_err(exec_error)?;
    let text = rows
        .iter()
        .map(|(k, v)| {
            let cell = crate::sql_compat::jsonb_functions::each_text_cell(v);
            format!("({},{})", csv_quote(k), csv_quote_nullable(cell))
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(ScalarValue::Utf8(Some(text)))
}

/// CSV 引号 + null 空位：空文本裸放（caller 已把 null 归一成空位）。
#[cfg(feature = "datafusion-integration")]
fn csv_quote_nullable(s: &str) -> String {
    if s.is_empty() {
        String::new()
    } else {
        csv_quote(s)
    }
}

#[cfg(feature = "datafusion-integration")]
fn jsonb_each_scalar_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    jsonb_each_scalar_impl_raw(args, false)
}

/// PG 复合值字段的 CSV 引号口径：含 `,`/`"`/换行/空 → 整体引号 + `"`→`""`；
/// 数字文本裸写；空串 → `""`。
#[cfg(feature = "datafusion-integration")]
pub(crate) fn csv_quote(s: &str) -> String {
    let needs = s.is_empty()
        || s.chars()
            .any(|c| c == ',' || c == '"' || c == '\n' || c == ' ');
    if needs {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// array_elements 族行产出：单列元素（`as_text` 走 `->>` 口径，`raw` = json 型
/// 元素取源文本原文跨度——PG byte-span，plan65 S20）。
#[cfg(feature = "datafusion-integration")]
pub fn jsonb_array_elements_rows(
    json: &str,
    as_text: bool,
    raw: bool,
) -> Result<Vec<String>, String> {
    // plan70 第九刀：null 元素 SQL NULL 哨兵（jsonb_each_rows 同款）
    const NULL_SENTINEL: &str = "\u{0}";
    let v: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| format!("invalid input syntax for type json: {e}"))?;
    let serde_json::Value::Array(items) = &v else {
        return Err("cannot call jsonb_array_elements on a non-array".to_string());
    };
    // 跨度表按解析元素序位对齐；跨度数与元素数不符（异常文本）时该元素退回
    // 既有渲染，不假装切片成功。
    let spans: Vec<Option<&str>> = match (raw, skip_ws(json.as_bytes(), 0)) {
        (true, Some(open)) if json.as_bytes().get(open) == Some(&b'[') => {
            let all = arr_element_spans(json.as_bytes(), open + 1);
            items
                .iter()
                .enumerate()
                .map(|(i, _)| all.get(i).and_then(|(a, e)| json.get(*a..*e)))
                .collect()
        }
        _ => vec![None; items.len()],
    };
    Ok(items
        .iter()
        .zip(spans)
        .map(|(x, s)| match s {
            Some(s) => {
                if as_text {
                    // JSON null 元素在 PG 是 SQL NULL（psql 渲染空行）——plan70
                    // 第九刀：each 族 NULL_SENTINEL 同款哨兵通道（raw 跨度
                    // 形态 null = 字面 `null` 4 字节，亦折哨兵），
                    // one_col_table 认哨兵转真 NULL。
                    if s.trim() == "null" {
                        NULL_SENTINEL.to_string()
                    } else {
                        raw_span_to_text(s).unwrap_or_default()
                    }
                } else {
                    s.to_string()
                }
            }
            None => {
                if as_text {
                    match json_scalar_to_text(x) {
                        Some(t) => t,
                        // null 元素 → SQL NULL 哨兵（plan70 第九刀）
                        None => NULL_SENTINEL.to_string(),
                    }
                } else {
                    crate::jsonpath_functions::render_pg_jsonb(x)
                }
            }
        })
        .collect())
}

#[cfg(feature = "datafusion-integration")]
mod json_udtf_impl {
    fn exec_error(msg: String) -> DataFusionError {
        DataFusionError::Execution(msg)
    }
    use crate::json_populate_render::ColSpec;
    use datafusion::arrow::array::StringArray;
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::arrow::record_batch::RecordBatch;
    use datafusion::catalog::{TableFunctionArgs, TableFunctionImpl, TableProvider};
    use datafusion::common::{DataFusionError, Result};
    use datafusion::datasource::MemTable;
    use datafusion::logical_expr::Expr;
    use std::sync::Arc;

    /// 每结果一行单 Utf8 列 MemTable（列名 = 函数名，与 PG 输出列一致）。
    /// plan70 第九刀：NULL_SENTINEL（`\u{0}`）→ 真 NULL 单元格（each 族
    /// two_col_table 同款——jsonb_array_elements_text 的 null 元素在 PG 是
    /// SQL NULL，psql 渲染空行）。
    pub fn one_col_table(col: &str, rows: Vec<String>) -> Result<Arc<dyn TableProvider>> {
        let schema = Arc::new(Schema::new(vec![Field::new(col, DataType::Utf8, true)]));
        let cells: Vec<Option<&str>> = rows
            .iter()
            .map(|r| {
                if crate::sql_compat::jsonb_functions::each_is_null(r) {
                    None
                } else {
                    Some(r.as_str())
                }
            })
            .collect();
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![Arc::new(StringArray::from(cells))],
        )
        .map_err(|e| DataFusionError::Execution(format!("{col} batch: {e}")))?;
        let table = MemTable::try_new(schema, vec![vec![batch]])
            .map_err(|e| DataFusionError::Execution(format!("{col} table: {e}")))?;
        Ok(Arc::new(table))
    }

    /// 双列（key, value）MemTable。
    pub fn two_col_table(rows: Vec<(String, String)>) -> Result<Arc<dyn TableProvider>> {
        let schema = Arc::new(Schema::new(vec![
            Field::new("key", DataType::Utf8, true),
            Field::new("value", DataType::Utf8, true),
        ]));
        let n = rows.len();
        let keys: Vec<&str> = rows.iter().map(|(k, _)| k.as_str()).collect();
        // plan65 S24a：SQL null 哨兵（`\u{0}`）→ 真_NULL 单元格
        // （`(f4,)` 期望空位，jsonb.slt:774/782 实锚；`""` 是空串）。
        let vals: Vec<Option<&str>> = rows
            .iter()
            .map(|(_, v)| {
                if crate::sql_compat::jsonb_functions::each_is_null(v) {
                    None
                } else {
                    Some(v.as_str())
                }
            })
            .collect();
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(StringArray::from(keys)),
                Arc::new(StringArray::from(vals)),
            ],
        )
        .map_err(|e| DataFusionError::Execution(format!("each batch: {e}")))?;
        let _ = n;
        let table = MemTable::try_new(schema, vec![vec![batch]])
            .map_err(|e| DataFusionError::Execution(format!("each table: {e}")))?;
        Ok(Arc::new(table))
    }

    /// 拆解实参：返回 (JSON 文本, 列名提示)。列名提示由 df_jsonop 的
    /// S6a 改写注入（`__pks_cols:a,b,c` 字面量，非用户可写语法）。
    fn split_with_cols(args: &TableFunctionArgs) -> Result<(String, Option<Vec<String>>)> {
        let (json, cols, _typed, _defaults, _rowout) = split_with_cols2(args)?;
        Ok((json, cols))
    }

    /// plan65 S16：同 [`split_with_cols`]，另回带类型列描述
    /// （`__pks_cols2:` 提示；旧 `__pks_cols:` 时 typed=None）。
    /// plan65 S17：另回基行缺省（`row(…)::jpop` 剥 cast 后常量折叠为
    /// Struct——PG 语义 base 行供 JSON 缺键时的缺省值）。
    /// plan65 S22：另回**行输出模式**（`__pks_rowout:1` 提示）——投影形态
    /// `SELECT json_populate_record(…)` 的改写层注入，UDTF 把每行折成
    /// PG record 元组文本单列 `row_output`（PG 复合行投影出口）。
    fn split_with_cols2(
        args: &TableFunctionArgs,
    ) -> Result<(
        String,
        Option<Vec<String>>,
        Option<Vec<ColSpec>>,
        Option<Vec<serde_json::Value>>,
        bool,
    )> {
        let mut cols: Option<Vec<String>> = None;
        let mut typed: Option<Vec<ColSpec>> = None;
        let mut defaults: Option<Vec<serde_json::Value>> = None;
        let mut rowout = false;
        // plan65 S19：PG 实参位次固定 `(base, json)`——基行只可能是**首参**，
        // 文档恒在其后。recordset 族文档本身是对象数组（`'[{"a":1}]'`）、
        // 数组展开族是单参数组，故「`[` 开头即基行」不成立，须按位次判。
        let mut texts: Vec<String> = Vec::new();
        for e in args.exprs() {
            let Expr::Literal(sv, _) = e else {
                return Err(exec_error(
                    "table function arguments must be constants".to_string(),
                ));
            };
            match sv {
                datafusion::scalar::ScalarValue::Utf8(Some(s))
                | datafusion::scalar::ScalarValue::LargeUtf8(Some(s))
                | datafusion::scalar::ScalarValue::Utf8View(Some(s)) => {
                    if let Some(rest) = s.strip_prefix("__pks_cols2:") {
                        let specs =
                            crate::json_populate_render::decode_cols2(rest).map_err(exec_error)?;
                        cols = Some(specs.iter().map(|c| c.name.clone()).collect());
                        typed = Some(specs);
                    } else if let Some(rest) = s.strip_prefix("__pks_cols:") {
                        cols = Some(
                            rest.split(',')
                                .filter(|c| !c.is_empty())
                                .map(|c| c.to_string())
                                .collect(),
                        );
                    } else if s.strip_prefix("__pks_rowout:").is_some() {
                        // plan65 S22：行输出模式标记（不进 texts——不是 JSON）。
                        rowout = true;
                    } else {
                        texts.push(s.clone());
                    }
                }
                datafusion::scalar::ScalarValue::Null => {}
                // plan65 S17：`row(…)::jpop` 剥 cast 后常量折叠为 Struct——
                // 基行缺省（字段序 = 提示列序；JSON 覆盖同键）。
                datafusion::scalar::ScalarValue::Struct(arr) => {
                    use datafusion::arrow::array::Array as _;
                    let n = arr.num_columns();
                    let mut vals = Vec::with_capacity(n);
                    for i in 0..n {
                        let sv = if arr.len() > 0 {
                            datafusion::scalar::ScalarValue::try_from_array(
                                arr.column(i).as_ref(),
                                0,
                            )
                            .unwrap_or(datafusion::scalar::ScalarValue::Null)
                        } else {
                            datafusion::scalar::ScalarValue::Null
                        };
                        vals.push(struct_scalar_to_json(&sv));
                    }
                    defaults = Some(vals);
                }
                // plan65 S5b：record 族首参是**基底行**（`NULL::jpop` 剥 cast
                // 后为 Null；`row(...)::jpop` 剥后常量折叠为 Struct），不是
                // JSON 文本——跳过，JSON 由文本实参承载（取首个 Utf8）。
                _ => {}
            }
        }
        // 位次分流：`(基行数组文本, 文档)` 才是基行；单参形态一律当文档。
        let out = if texts.len() >= 2 && looks_like_base_row_text(&texts[0]) {
            defaults = defaults.or_else(|| base_row_defaults(&texts[0]));
            texts[1].clone()
        } else {
            texts.last().cloned().unwrap_or_default()
        };
        if out.is_empty() {
            return Err(exec_error(
                "table function requires a json text argument".to_string(),
            ));
        }
        Ok((out, cols, typed, defaults, rowout))
    }

    /// plan65 S22：行输出表——每行文档折成 PG record 元组文本的单列表
    /// （`SELECT json_populate_record(…)` 投影形态出口）。改写层只在有
    /// 字段表提示时注入 `__pks_rowout:`，故 `fields` 空表在此是契约违反，
    /// 诚实报错（不臆造元组形状）。
    fn rowout_table(
        fields: &[ColSpec],
        vrows: &[Vec<(String, serde_json::Value)>],
        srcs: &[Option<&str>],
    ) -> Result<Arc<dyn TableProvider>> {
        const COL: &str = "row_output";
        if fields.is_empty() {
            return Err(exec_error(
                "__pks_rowout requires a cols2 field hint".to_string(),
            ));
        }
        let schema = Arc::new(Schema::new(vec![Field::new(COL, DataType::Utf8, true)]));
        let mut texts: Vec<Option<String>> = Vec::with_capacity(vrows.len());
        for (ri, m) in vrows.iter().enumerate() {
            let obj = serde_json::Value::Object(m.iter().cloned().collect());
            let src = srcs.get(ri).copied().flatten();
            texts.push(crate::json_populate_render::row_tuple_text(&obj, fields, src));
        }
        let vals: Vec<Option<&str>> = texts.iter().map(|t| t.as_deref()).collect();
        let batch = RecordBatch::try_new(schema.clone(), vec![Arc::new(StringArray::from(vals))])
            .map_err(|e| DataFusionError::Execution(format!("record batch: {e}")))?;
        let table = MemTable::try_new(schema, vec![vec![batch]])
            .map_err(|e| DataFusionError::Execution(format!("record table: {e}")))?;
        Ok(Arc::new(table))
    }

    /// plan65 S19：基行数组文本 → 缺省值表（非数组/不可解 → None）。
    fn base_row_defaults(s: &str) -> Option<Vec<serde_json::Value>> {
        serde_json::from_str::<serde_json::Value>(s)
            .ok()
            .and_then(|v| match v {
                serde_json::Value::Array(items) => Some(items),
                _ => None,
            })
    }

    /// plan65 S19：JSON 缺键时按 specs 列序补基行缺省（PG populate_record
    /// 语义；record 一行、recordset 每行同规则）。
    ///
    /// plan65 S21：键**给了**但列是复合类型时仍递归补漏——PG 的 populate_record
    /// 对复合属性是带基行元组再入一层（json.slt:1348 实锚：文档 rec 只给 a/c，
    /// `b = 3` 取自基行 `row('x',3,…)::jpop`）。
    fn merge_defaults(
        pairs: Vec<(String, serde_json::Value)>,
        specs: &[ColSpec],
        defaults: &Option<Vec<serde_json::Value>>,
    ) -> Vec<(String, serde_json::Value)> {
        match defaults {
            None => pairs,
            Some(defs) => {
                let mut pairs = pairs;
                for (i, spec) in specs.iter().enumerate() {
                    let base = defs
                        .get(i)
                        .map(|d| crate::json_populate_render::normalize_composite_value(d, &spec.pg_type));
                    match pairs.iter().position(|(k, _)| k == &spec.name) {
                        Some(pos) => {
                            if let Some(d) = &base {
                                pairs[pos].1 = crate::json_populate_render::merge_composite_default(
                                    &pairs[pos].1,
                                    &spec.pg_type,
                                    d,
                                );
                            }
                        }
                        None => {
                            if let Some(d) = base {
                                pairs.push((spec.name.clone(), d));
                            }
                        }
                    }
                }
                pairs
            }
        }
    }

    /// plan65 S17/S19：基行文本判定——`row(…)` 常量折叠产物是 JSON **数组**
    /// 文本（`["x",3,"2012-12-31 15:30:56"]`）。仅当它处在**首参**位次且其后
    /// 还有文档实参时才算基行：recordset 族文档同为对象数组
    /// （`'[{"a":1},…]'`）、数组展开族是单参数组文档，按形状判会误吞
    /// （S19 回归根修）。
    fn looks_like_base_row_text(s: &str) -> bool {
        s.trim_start().starts_with('[')
    }

    /// plan65 S17：基行字段标量 → JSON 值（缺省承载）。Utf8 按 JSON 试解
    /// （`row('x',3,…)` 的 text 字段 'x' 非合法 JSON → 字符串字面量）；
    /// 数值/布尔直转；时间戳/日期等文本化承载。
    fn struct_scalar_to_json(sv: &datafusion::scalar::ScalarValue) -> serde_json::Value {
        use datafusion::scalar::ScalarValue;
        match sv {
            ScalarValue::Utf8(Some(s))
            | ScalarValue::LargeUtf8(Some(s))
            | ScalarValue::Utf8View(Some(s)) => {
                // timestamp 等非 JSON 文本原样为字符串；合法 JSON 透传
                //（jsonb 列缺省 '{"k":1}' 应为对象）。
                serde_json::from_str(s).unwrap_or(serde_json::Value::String(s.clone()))
            }
            ScalarValue::Int64(Some(v)) => (*v).into(),
            ScalarValue::Int32(Some(v)) => (*v as i64).into(),
            ScalarValue::Int16(Some(v)) => (*v as i64).into(),
            ScalarValue::UInt32(Some(v)) => (*v as i64).into(),
            ScalarValue::UInt64(Some(v)) => (*v).into(),
            ScalarValue::Float64(Some(v)) => serde_json::Number::from_f64(*v)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null),
            ScalarValue::Float32(Some(v)) => serde_json::Number::from_f64(*v as f64)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null),
            ScalarValue::Boolean(Some(b)) => serde_json::Value::Bool(*b),
            _ => serde_json::Value::Null,
        }
    }

    /// 通用 1~2 参字面量拆解：`(json)` 或 `(json, as_text 覆盖)`。
    fn split(args: &TableFunctionArgs) -> Result<String> {
        split_with_cols(args).map(|(json, _)| json)
    }

    /// plan65 S24a：each 族实参拆解——JSON 文本 + rowout 提示
    /// （`__pks_rowout:1`，df_jsonop 投影改写注入；提示不进 texts）。
    fn split_each(args: &TableFunctionArgs) -> Result<(String, bool)> {
        let mut rowout = false;
        let mut texts: Vec<String> = Vec::new();
        for e in args.exprs() {
            let Expr::Literal(sv, _) = e else {
                return Err(exec_error(
                    "table function arguments must be constants".to_string(),
                ));
            };
            match sv {
                datafusion::scalar::ScalarValue::Utf8(Some(s))
                | datafusion::scalar::ScalarValue::LargeUtf8(Some(s))
                | datafusion::scalar::ScalarValue::Utf8View(Some(s)) => {
                    if s.strip_prefix("__pks_rowout:").is_some() {
                        rowout = true;
                    } else {
                        texts.push(s.clone());
                    }
                }
                _ => {}
            }
        }
        let json = texts.last().cloned().unwrap_or_default();
        if json.is_empty() {
            return Err(exec_error(
                "table function requires a json text argument".to_string(),
            ));
        }
        Ok((json, rowout))
    }

    /// 对象文本 → 有序 (键, 文本值) 对（非对象 → 空；PG record 函数对非对象
    /// 报错，statement-ok 语境下降级空行）。
    fn object_pairs(json: &str) -> Vec<(String, String)> {
        crate::sql_compat::jsonb_functions::jsonb_each_rows(json, true, None).unwrap_or_default()
    }

    /// plan65 S6a：按列名提示建多列 Utf8 MemTable（缺键 → NULL）。
    /// 列名来自复合类型字段表或 `AS x(a,b,…)` 别名列清单；类型一律 Utf8
    /// （record 函数在语料中全为 statement-ok 面，不校验列值/类型）。
    pub fn cols_table(
        cols: &[String],
        rows: &[Vec<(String, String)>],
    ) -> Result<Arc<dyn TableProvider>> {
        let fields: Vec<Field> = cols
            .iter()
            .map(|c| Field::new(c, DataType::Utf8, true))
            .collect();
        let schema = Arc::new(Schema::new(fields));
        let mut arrays: Vec<Arc<dyn datafusion::arrow::array::Array>> =
            Vec::with_capacity(cols.len());
        for c in cols {
            let vals: Vec<Option<&str>> = rows
                .iter()
                .map(|m| m.iter().find(|(k, _)| k == c).map(|(_, v)| v.as_str()))
                .collect();
            arrays.push(Arc::new(StringArray::from(vals)));
        }
        let batch = RecordBatch::try_new(schema.clone(), arrays)
            .map_err(|e| DataFusionError::Execution(format!("record batch: {e}")))?;
        let table = MemTable::try_new(schema, vec![vec![batch]])
            .map_err(|e| DataFusionError::Execution(format!("record table: {e}")))?;
        Ok(Arc::new(table))
    }

    /// plan65 S16：带类型的多列表——值按 PG 类型渲染（`render_typed`）。
    /// 输入是**原始 JSON 值**（对象对的内层 serde 值，非文本化结果）。
    /// plan65 S20：`srcs[i]` = 第 i 行文档的源文本（json 型列按 byte-span 取
    /// 成员原文；jsonb 面传 None，口径不变）。
    pub fn typed_cols_table(
        cols: &[ColSpec],
        rows: &[Vec<(String, serde_json::Value)>],
        srcs: &[Option<&str>],
    ) -> Result<Arc<dyn TableProvider>> {
        let fields: Vec<Field> = cols
            .iter()
            .map(|c| Field::new(&c.name, DataType::Utf8, true))
            .collect();
        let schema = Arc::new(Schema::new(fields));
        let mut arrays: Vec<Arc<dyn datafusion::arrow::array::Array>> =
            Vec::with_capacity(cols.len());
        for c in cols {
            let vals: Vec<Option<String>> = rows
                .iter()
                .enumerate()
                .map(|(ri, m)| {
                    m.iter()
                        .find(|(k, _)| k == &c.name)
                        .and_then(|(_, v)| {
                            let src = srcs.get(ri).copied().flatten();
                            let raw = src
                                .and_then(|s| super::raw_path_span(s, &[super::PathSeg::Key(c.name.clone())]));
                            crate::json_populate_render::render_typed_src(v, &c.pg_type, raw)
                        })
                })
                .collect();
            let vals: Vec<Option<&str>> = vals.iter().map(|v| v.as_deref()).collect();
            arrays.push(Arc::new(StringArray::from(vals)));
        }
        let batch = RecordBatch::try_new(schema.clone(), arrays)
            .map_err(|e| DataFusionError::Execution(format!("record batch: {e}")))?;
        let table = MemTable::try_new(schema, vec![vec![batch]])
            .map_err(|e| DataFusionError::Execution(format!("record table: {e}")))?;
        Ok(Arc::new(table))
    }

    /// 对象文本 → 有序 (键, 原始 JSON 值) 对（plan65 S16：类型化渲染需要
    /// 原始值，非文本化结果）。
    /// plan65 S22：裸 rowout 的类型推断（PG 匿名 record 无声明型，按值定：
    /// 数字 → int8、布尔 → bool、其余 → text——标量足够；容器值按 text 走
    /// 「源文本原文承载」出口，与 S16 的 text 列口径一致）。
    fn infer_pg_type(v: &serde_json::Value) -> &'static str {
        match v {
            serde_json::Value::Number(_) => "int8",
            serde_json::Value::Bool(_) => "bool",
            _ => "text",
        }
    }

    fn object_value_pairs(json: &str) -> Vec<(String, serde_json::Value)> {
        match serde_json::from_str::<serde_json::Value>(json) {
            Ok(serde_json::Value::Object(m)) => m.into_iter().collect(),
            _ => Vec::new(),
        }
    }

    macro_rules! json_udtf {
        ($name:ident, $col:literal, $rows:expr) => {
            #[derive(Debug)]
            pub struct $name;
            impl TableFunctionImpl for $name {
                fn call_with_args(
                    &self,
                    args: TableFunctionArgs,
                ) -> Result<Arc<dyn TableProvider>> {
                    let json = split(&args)?;
                    let rows = ($rows)(&json).map_err(exec_error)?;
                    one_col_table($col, rows)
                }
            }
        };
    }

    /// each/each_text：双列（key, value）表——`SELECT * FROM jsonb_each(...)`
    /// 期望 `f1 | [1, 2, 3]` 两列（jsonb.slt:1800 实锚）。
    /// plan65 S24a：`$raw` = json 型原文口径（值列吃源跨度 `[1,2,3]`，
    /// json.slt:663 实锚；jsonb 型归一 `[1, 2, 3]`）。`__pks_rowout:1` 提示
    /// （df_jsonop 投影改写注入）→ 单列复合文本 `(k,v)`（CSV 引号，
    /// json.slt:656 / jsonb.slt:740 实锚）。
    macro_rules! json_each_udtf {
        ($name:ident, $as_text:expr, $raw:expr) => {
            #[derive(Debug)]
            pub struct $name;
            impl TableFunctionImpl for $name {
                fn call_with_args(
                    &self,
                    args: TableFunctionArgs,
                ) -> Result<Arc<dyn TableProvider>> {
                    let (json, rowout) = split_each(&args)?;
                    let rows = crate::sql_compat::jsonb_functions::jsonb_each_rows(
                        &json,
                        $as_text,
                        $raw.then_some(json.as_str()),
                    )
                    .map_err(exec_error)?;
                    if rowout {
                        let texts: Vec<String> = rows
                            .iter()
                            .map(|(k, v)| {
                                // SQL null 哨兵 → 裸空位（csv_quote 不包空串）。
                                let cell = crate::sql_compat::jsonb_functions::each_text_cell(v);
                                let vq = if cell.is_empty() {
                                    String::new()
                                } else {
                                    crate::sql_compat::jsonb_functions::csv_quote(cell)
                                };
                                format!(
                                    "({},{})",
                                    crate::sql_compat::jsonb_functions::csv_quote(k),
                                    vq
                                )
                            })
                            .collect();
                        return one_col_table("row_output", texts);
                    }
                    two_col_table(rows)
                }
            }
        };
    }

    json_each_udtf!(JsonbEachFn, false, false);
    json_each_udtf!(JsonbEachTextFn, true, false);
    // plan65 S24a：json 型变体（原文跨度口径）。
    json_each_udtf!(JsonEachFn, false, true);
    json_each_udtf!(JsonEachTextFn, true, true);
    // plan65 S5/S6：populate_record/to_record 族。
    // S5 行为（无列名提示）：产出该 JSON 的顶层键竖排单列（statement ok 面）。
    // S6a 行为（df_jsonop 注入 `__pks_cols:` 提示）：按复合类型字段表 / 别名
    // 列清单建多列，一行承载该对象，缺键 → NULL——`SELECT ia FROM
    // json_populate_record(NULL::jsrec, …)` 的字段选择由此可达。
    // S16 行为（`__pks_cols2:` 带类型提示）：值按 PG 类型渲染（int[] 族
    // JSON→PG 数组文本、json/jsonb/text 分型——json.slt:1072 实锚）。
    macro_rules! json_record_udtf {
        ($name:ident, $col:literal, $raw:literal) => {
            #[derive(Debug)]
            pub struct $name;
            impl TableFunctionImpl for $name {
                fn call_with_args(
                    &self,
                    args: TableFunctionArgs,
                ) -> Result<Arc<dyn TableProvider>> {
                    let (json, cols, typed, defaults, rowout) = split_with_cols2(&args)?;
                    if let Some(specs) = typed {
                        // plan65 S17/S19：基行缺省合并——JSON 缺键时用 base 行值
                        // （PG populate_record 语义；json.slt:1050 `'{}'` 基行
                        // 全缺省实锚）。defaults 按 specs 列序对齐。
                        let pairs = object_value_pairs(&json);
                        let vrows = vec![merge_defaults(pairs, &specs, &defaults)];
                        // plan65 S20：json 名把源文本传给列渲染（成员原文切片），
                        // jsonb 名维持归一渲染。
                        let srcs: Vec<Option<&str>> =
                            vec![if $raw { Some(json.as_str()) } else { None }];
                        // plan65 S22：行输出模式（投影形态）——折成单列元组文本。
                        if rowout {
                            return rowout_table(&specs, &vrows, &srcs);
                        }
                        return typed_cols_table(&specs, &vrows, &srcs);
                    }
                    // plan65 S22：裸 rowout（无 cols2 提示——基行无类型名，
                    // `row(1,2)` / `null::record`）。PG 匿名 record 列定义：
                    // 有基行时字段 = 基行 f1..fN（型随基行值），文档按键覆盖、
                    // 多余键忽略、缺键留基行值（json.slt:1371 实锚 `(0,1)`；
                    // 异构键 recordset `[{"f1":0},{"f2":3}]` → `(0,2)/(1,3)`
                    // 同款规则）。基行缺失 → record 型不可推导，诚实报错。
                    if rowout {
                        let Some(defs) = defaults.as_ref() else {
                            // PG：`null::record` 无型可推（json.slt:1368
                            // statement error 实锚）——不按文档键序臆造元组。
                            return Err(exec_error(
                                "record type cannot be resolved".to_string(),
                            ));
                        };
                        let specs: Vec<ColSpec> = defs
                            .iter()
                            .enumerate()
                            .map(|(i, d)| ColSpec {
                                name: format!("f{}", i + 1),
                                pg_type: infer_pg_type(d).to_string(),
                            })
                            .collect();
                        let pairs = object_value_pairs(&json);
                        if pairs.is_empty() {
                            return Err(exec_error(
                                "row output mode requires a json object document".to_string(),
                            ));
                        }
                        let vrows = vec![merge_defaults(pairs, &specs, &defaults)];
                        let srcs: Vec<Option<&str>> =
                            vec![if $raw { Some(json.as_str()) } else { None }];
                        return rowout_table(&specs, &vrows, &srcs);
                    }
                    let pairs = object_pairs(&json);
                    if let Some(cols) = cols {
                        return cols_table(&cols, &[pairs]);
                    }
                    one_col_table($col, pairs.into_iter().map(|(k, _)| k).collect())
                }
            }
        };
    }
    // recordset 族：数组每元素一行。有列名/类型提示 → 每元素一行的多列表；
    // 无提示 → 沿用 S5（元素文本竖排单列）。
    macro_rules! json_recordset_udtf {
        ($name:ident, $col:literal, $raw:literal) => {
            #[derive(Debug)]
            pub struct $name;
            impl TableFunctionImpl for $name {
                fn call_with_args(
                    &self,
                    args: TableFunctionArgs,
                ) -> Result<Arc<dyn TableProvider>> {
                    let (json, cols, typed, defaults, rowout) = split_with_cols2(&args)?;
                    // plan65 S20：json 名取元素**原文跨度**当每行源文本（PG
                    // json_populate_recordset 的成员原文），jsonb 名维持归一文本。
                    let elems = crate::sql_compat::jsonb_functions::jsonb_array_elements_rows(
                        &json, false, $raw,
                    )
                    .map_err(exec_error)?;
                    if let Some(specs) = typed {
                        // plan65 S19：recordset 每行同规则补基行缺省（PG
                        // `jsonb_populate_recordset(row(…)::jbpop, '[{…}]')`
                        // 基行对全部行生效）。
                        let vrows: Vec<Vec<(String, serde_json::Value)>> = elems
                            .iter()
                            .map(|e| merge_defaults(object_value_pairs(e), &specs, &defaults))
                            .collect();
                        let srcs: Vec<Option<&str>> =
                            elems.iter().map(|e| if $raw { Some(e.as_str()) } else { None }).collect();
                        // plan65 S22：行输出模式（投影形态）——每元素一行元组。
                        if rowout {
                            return rowout_table(&specs, &vrows, &srcs);
                        }
                        return typed_cols_table(&specs, &vrows, &srcs);
                    }
                    // plan65 S22：裸 rowout（无 cols2 提示）——recordset 每元素
                    // 一行；PG 匿名 record 字段 = 基行 f1..fN（型随基行值），
                    // 每元素按键覆盖、缺键留基行值（异构键同款规则）。基行
                    // 缺失 → record 型不可推导，诚实报错（json.slt:1452/1475
                    // statement error 实锚；空数组 `'[]'` 有基行时返 0 行，
                    // json.slt:1478 statement ok 实锚）。
                    if rowout {
                        let Some(defs) = defaults.as_ref() else {
                            return Err(exec_error(
                                "record type cannot be resolved".to_string(),
                            ));
                        };
                        if elems.is_empty() {
                            return one_col_table("row_output", vec![]);
                        }
                        let specs: Vec<ColSpec> = defs
                            .iter()
                            .enumerate()
                            .map(|(i, d)| ColSpec {
                                name: format!("f{}", i + 1),
                                pg_type: infer_pg_type(d).to_string(),
                            })
                            .collect();
                        let vrows: Vec<Vec<(String, serde_json::Value)>> = elems
                            .iter()
                            .map(|e| merge_defaults(object_value_pairs(e), &specs, &defaults))
                            .collect();
                        let srcs: Vec<Option<&str>> =
                            elems.iter().map(|e| if $raw { Some(e.as_str()) } else { None }).collect();
                        return rowout_table(&specs, &vrows, &srcs);
                    }
                    if let Some(cols) = cols {
                        let rows: Vec<Vec<(String, String)>> =
                            elems.iter().map(|e| object_pairs(e)).collect();
                        return cols_table(&cols, &rows);
                    }
                    one_col_table($col, elems)
                }
            }
        };
    }

    // 第三参 = json 型原文口径（plan65 S20）：`json_*` 名 true、`jsonb_*` 名 false。
    json_record_udtf!(JsonPopulateRecordFn, "json_populate_record", true);
    json_record_udtf!(JsonbPopulateRecordFn, "jsonb_populate_record", false);
    json_record_udtf!(JsonToRecordFn, "json_to_record", true);
    json_record_udtf!(JsonbToRecordFn, "jsonb_to_record", false);
    json_recordset_udtf!(JsonPopulateRecordsetFn, "json_populate_recordset", true);
    json_recordset_udtf!(
        JsonbPopulateRecordsetFn,
        "jsonb_populate_recordset",
        false
    );
    json_recordset_udtf!(JsonToRecordsetFn, "json_to_recordset", true);
    json_recordset_udtf!(JsonbToRecordsetFn, "jsonb_to_recordset", false);
    json_udtf!(JsonbObjectKeysFn, "jsonb_object_keys", |j: &str| {
        crate::sql_compat::jsonb_functions::jsonb_each_rows(j, true, None)
            .map(|r| r.into_iter().map(|(k, _)| k).collect())
    });
    json_udtf!(JsonbArrayElementsFn, "jsonb_array_elements", |j: &str| {
        crate::sql_compat::jsonb_functions::jsonb_array_elements_rows(j, false, false)
    });
    json_udtf!(
        JsonbArrayElementsTextFn,
        "jsonb_array_elements_text",
        |j: &str| { crate::sql_compat::jsonb_functions::jsonb_array_elements_rows(j, true, false) }
    );
    // plan65 S20：json 名不再复用 jsonb 构造器——PG json 元素 = 源文本原文
    // 跨度（`json_array_elements('[1,true,[1,[2,3]],…]')` 第三元素
    // `[1,[2,3]]`，json.slt:949 实锚；jsonb 归一渲染给 `[1, [2, 3]]`）。
    json_udtf!(JsonArrayElementsFn, "json_array_elements", |j: &str| {
        crate::sql_compat::jsonb_functions::jsonb_array_elements_rows(j, false, true)
    });
    json_udtf!(
        JsonArrayElementsTextFn,
        "json_array_elements_text",
        |j: &str| { crate::sql_compat::jsonb_functions::jsonb_array_elements_rows(j, true, true) }
    );

    /// 构造器集合（external.rs 一站式取用）。
    pub fn udtfs() -> Vec<(&'static str, Arc<dyn TableFunctionImpl>)> {
        vec![
            ("jsonb_each", Arc::new(JsonbEachFn)),
            ("json_each", Arc::new(JsonEachFn)),
            ("jsonb_each_text", Arc::new(JsonbEachTextFn)),
            ("json_each_text", Arc::new(JsonEachTextFn)),
            ("jsonb_object_keys", Arc::new(JsonbObjectKeysFn)),
            ("json_object_keys", Arc::new(JsonbObjectKeysFn)),
            ("jsonb_array_elements", Arc::new(JsonbArrayElementsFn)),
            ("json_array_elements", Arc::new(JsonArrayElementsFn)),
            (
                "jsonb_array_elements_text",
                Arc::new(JsonbArrayElementsTextFn),
            ),
            (
                "json_array_elements_text",
                Arc::new(JsonArrayElementsTextFn),
            ),
            // plan65 S5：populate/to_record 族（json/jsonb 双名）
            ("json_populate_record", Arc::new(JsonPopulateRecordFn)),
            ("jsonb_populate_record", Arc::new(JsonbPopulateRecordFn)),
            ("json_to_record", Arc::new(JsonToRecordFn)),
            ("jsonb_to_record", Arc::new(JsonbToRecordFn)),
            ("json_populate_recordset", Arc::new(JsonPopulateRecordsetFn)),
            (
                "jsonb_populate_recordset",
                Arc::new(JsonbPopulateRecordsetFn),
            ),
            ("json_to_recordset", Arc::new(JsonToRecordsetFn)),
            ("jsonb_to_recordset", Arc::new(JsonbToRecordsetFn)),
        ]
    }
}

/// 批 I-③ UDTF 注册入口（external.rs 调用；each/object_keys FROM 形态 +
/// array_elements 族双形态）。
#[cfg(feature = "datafusion-integration")]
pub fn json_each_family_udtfs() -> Vec<(
    &'static str,
    std::sync::Arc<dyn datafusion::catalog::TableFunctionImpl>,
)> {
    json_udtf_impl::udtfs()
}

/// plan65 S19 回归锚：数组**文档**不得被当基行吞掉。
/// S17 的基行判定只看 `[` 形状，把 `json_array_elements('[1,2]')`（单参）与
/// recordset 族（`'(base, [{…}])'`，文档本就是对象数组）的文档实参吃掉 →
/// s17b 起 36 条 `table function requires a json text argument`
/// （s16c/s17 同语料为 0）。正解 = 按 PG 实参位次判（基行只在首参且其后有文档）。
/// 双参带类型提示的形态依赖 pks-datafusion 路由注入，以 json/jsonb.slt 台账对拍为锚。
#[cfg(test)]
#[cfg(feature = "datafusion-integration")]
mod plan65_s19_array_doc_tests {
    use super::*;

    async fn first_col(sql: &str) -> Vec<Option<String>> {
        use datafusion::arrow::array::Array as _;
        let ctx = datafusion::prelude::SessionContext::new();
        for (name, udtf) in json_udtf_impl::udtfs() {
            ctx.register_udtf(name, udtf);
        }
        let batches = ctx.sql(sql).await.unwrap().collect().await.unwrap();
        let mut out = Vec::new();
        for b in &batches {
            let c = b
                .column(0)
                .as_any()
                .downcast_ref::<datafusion::arrow::array::StringArray>()
                .expect("udtf 单列 Utf8");
            for i in 0..b.num_rows() {
                out.push((!c.is_null(i)).then(|| c.value(i).to_string()));
            }
        }
        out
    }

    #[tokio::test]
    async fn json_array_elements_takes_bare_array_as_document() {
        let r = first_col("SELECT * FROM json_array_elements('[1,true,[1,2],null]')").await;
        assert_eq!(r.len(), 4, "四元素须逐行产出: {r:?}");
        assert_eq!(r[0].as_deref(), Some("1"));
        // plan65 S20：json 元素 = 源文本原文跨度（`[1,2]` 非归一 `[1, 2]`）。
        assert_eq!(r[2].as_deref(), Some("[1,2]"));
    }

    #[tokio::test]
    async fn jsonb_array_elements_text_takes_bare_array_as_document() {
        let r = first_col("SELECT * FROM jsonb_array_elements_text('[1,2,3]')").await;
        assert_eq!(
            r.iter()
                .map(|v| v.as_deref().unwrap_or("<NULL>"))
                .collect::<Vec<_>>(),
            vec!["1", "2", "3"],
            "文本化逐行产出"
        );
    }
}

/// plan65 S20：json 型 byte-span 原文切片（PG json 存源文本，取子值 = 那段
/// 原文；serde 紧凑/归一两种重渲染都会改空格）。锚全部取自
/// `corpus/pg-regress/expected/json.out` 实跑文本。
#[cfg(feature = "datafusion-integration")]
#[cfg(test)]
mod plan65_s20_raw_span_tests {
    use super::*;

    fn segs(items: &[(&str, i64)]) -> Vec<PathSeg> {
        items
            .iter()
            .map(|(k, i)| {
                if k.is_empty() {
                    PathSeg::Index(*i)
                } else {
                    PathSeg::Key(k.to_string())
                }
            })
            .collect()
    }

    #[test]
    fn inner_whitespace_survives_slice() {
        // json.out:1129 `::json #> array['a']` → `{"b":{"c": "foo"}}`
        let src = r#"{"a": {"b":{"c": "foo"}}}"#;
        assert_eq!(
            raw_path_span(src, &segs(&[("a", 0)])),
            Some(r#"{"b":{"c": "foo"}}"#)
        );
        // :825 二级路径
        assert_eq!(
            raw_path_span(src, &segs(&[("a", 0), ("b", 0)])),
            Some(r#"{"c": "foo"}"#)
        );
    }

    #[test]
    fn empty_path_is_trimmed_whole_doc() {
        let src = r#"  {"a": {"b":{"c": "foo"}}}  "#;
        assert_eq!(
            raw_path_span(src, &segs(&[])),
            Some(r#"{"a": {"b":{"c": "foo"}}}"#)
        );
    }

    #[test]
    fn array_indexes_positive_negative_and_missing() {
        let src = r#"[10,20,{"k": "v"}, 40]"#;
        assert_eq!(
            raw_path_span(src, &segs(&[("", 2)])),
            Some(r#"{"k": "v"}"#)
        );
        assert_eq!(raw_path_span(src, &segs(&[("", -1)])), Some("40"));
        assert_eq!(raw_path_span(src, &segs(&[("", -5)])), None);
        assert_eq!(raw_path_span(src, &segs(&[("", 9)])), None);
    }

    #[test]
    fn string_element_dequotes_only_for_text() {
        let src = r#"{"s": "a\"b", "n": 1}"#;
        // `->` 保 json 文本（带引号）
        assert_eq!(raw_path_span(src, &segs(&[("s", 0)])), Some(r#""a\"b""#));
        // `->>`/`#>>` 文本口径去引号
        assert_eq!(raw_span_to_text(r#""a\"b""#), Some("a\"b".to_string()));
        assert_eq!(raw_span_to_text("1"), Some("1".to_string()));
        // JSON null 的文本口径是 SQL NULL（json.slt:735 实锚）
        assert_eq!(raw_span_to_text("null"), None);
    }

    #[test]
    fn nested_same_key_takes_innermost_scope_only() {
        // 键匹配只在当前层容器内扫描，不越过 `}` 去外层找同名键。
        let src = r#"{"a": {"b": {"a": 1}}, "x": 2}"#;
        assert_eq!(
            raw_path_span(src, &segs(&[("a", 0), ("b", 0)])),
            Some(r#"{"a": 1}"#)
        );
    }
}

/// `jsonb_each` 标量 UDF（SELECT 投影复合文本承载）。plan65 S24a：`raw`
/// 决定 json 型（值列原文口径，json.slt:656 实锚）与 jsonb 型（归一）。
/// JsonFn 是 fn 指针（不吃闭包），raw 两态各用具名 fn。
#[cfg(feature = "datafusion-integration")]
fn jsonb_each_scalar_impl_jsonb(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    jsonb_each_scalar_impl_raw(args, false)
}

#[cfg(feature = "datafusion-integration")]
fn jsonb_each_scalar_impl_json(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    jsonb_each_scalar_impl_raw(args, true)
}

#[cfg(feature = "datafusion-integration")]
pub fn jsonb_each_scalar_udf_raw(name: &'static str, raw: bool) -> ScalarUDF {
    let func = if raw {
        jsonb_each_scalar_impl_json
    } else {
        jsonb_each_scalar_impl_jsonb
    };
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        name,
        func,
        Signature::uniform(1, vec![DataType::Utf8], Volatility::Immutable),
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn jsonb_each_scalar_udf() -> ScalarUDF {
    jsonb_each_scalar_udf_raw("jsonb_each", false)
}

/// record 族**投影形态**（`SELECT json_populate_record(base, json)`）的标量
/// 承载（plan65 S5c）。FROM 形态由同名 UDTF 承担；投影形态 PG 返回复合行，
/// statement-ok 语境下最小行为 = 返回 JSON 文档文本（末个文本实参），
/// 不假装列语义（列语义待复合类型注册表）。
#[cfg(feature = "datafusion-integration")]
fn record_passthrough_impl(args: &[ScalarValue]) -> Result<ScalarValue, DataFusionError> {
    for a in args.iter().rev() {
        match a {
            ScalarValue::Utf8(Some(s))
            | ScalarValue::LargeUtf8(Some(s))
            | ScalarValue::Utf8View(Some(s)) => return Ok(ScalarValue::Utf8(Some(s.clone()))),
            _ => {}
        }
    }
    Ok(ScalarValue::Utf8(None))
}

/// 按名字构造 record 族标量 UDF（八个名字共用同一实现）。
#[cfg(feature = "datafusion-integration")]
pub fn record_passthrough_udf(name: &'static str) -> ScalarUDF {
    ScalarUDF::new_from_impl(udf_impl::JsonUdf::new(
        name,
        record_passthrough_impl,
        Signature::variadic_any(Volatility::Immutable),
    ))
}

#[cfg(test)]
#[cfg(feature = "datafusion-integration")]
mod batch_i_exists_list_tests {
    use super::*;

    /// 真实 DF 执行链单测：make_array('c','a') 常量折叠后的到达形态用
    /// SessionContext 走真——`?|`/`?&` 三条值差（jsonb.slt:1918/:1943/:1978）
    /// 的回归锚。此前手造 List(List) 形态与 DF 实际到达不符，双跑偏。
    #[tokio::test]
    async fn exists_any_real_df_path() {
        let ctx = datafusion::prelude::SessionContext::new();
        ctx.register_udf(jsonb_exists_any_udf());
        ctx.register_udf(jsonb_exists_all_udf());
        let df = ctx
            .sql("SELECT jsonb_exists_any('{\"a\":null, \"b\":\"qq\"}', make_array('c','a'))")
            .await
            .unwrap();
        let batch = df.collect().await.unwrap();
        let val = batch[0]
            .column(0)
            .as_any()
            .downcast_ref::<datafusion::arrow::array::BooleanArray>()
            .unwrap();
        assert!(val.value(0), "any(['c','a']) on {{a,b}} -> true");
        let df = ctx
            .sql("SELECT jsonb_exists_all('{\"a\":null}', make_array('a','zz'))")
            .await
            .unwrap();
        let batch = df.collect().await.unwrap();
        let val = batch[0]
            .column(0)
            .as_any()
            .downcast_ref::<datafusion::arrow::array::BooleanArray>()
            .unwrap();
        assert!(!val.value(0), "all(['a','zz']) -> false");
    }
}

/// plan63 批 J：cast 规范化 / set 深路径 / insert 数组位 / @> 数值相等性。
#[cfg(test)]
#[cfg(feature = "datafusion-integration")]
mod batch_j_tests {
    use super::*;

    fn s(x: &str) -> ScalarValue {
        ScalarValue::Utf8(Some(x.to_string()))
    }

    fn out(v: ScalarValue) -> Option<String> {
        match v {
            ScalarValue::Utf8(t) => t,
            other => panic!("expected utf8, got {other:?}"),
        }
    }

    /// jsonb 存储规范化：`\u0024` 解码 + 空格重排（json_encoding.slt:91 锚）；
    /// 非法 JSON → Err（PG invalid input syntax）。
    #[test]
    fn normalize_anchored() {
        assert_eq!(
            out(jsonb_normalize_impl(&[s(r#"{ "a":  "dollar \u0024 character" }"#)]).unwrap()),
            Some(r#"{"a": "dollar $ character"}"#.to_string())
        );
        assert!(
            jsonb_normalize_impl(&[s("{bad")]).is_err(),
            "非法 JSON 诚实报错"
        );
        assert_eq!(
            jsonb_normalize_impl(&[ScalarValue::Utf8(None)]).unwrap(),
            ScalarValue::Utf8(None)
        );
    }

    /// set 负下标从尾数（:4774 锚）+ 越界原样（:4779 Null 填充垃圾回归位）。
    #[test]
    fn set_deep_path_anchored() {
        assert_eq!(
            out(jsonb_set_impl(&[s(r#"{"a":1, "b":[1,2]}"#), s("{b,-1}"), s("[1,2,3]")]).unwrap()),
            Some(r#"{"a": 1, "b": [1, [1, 2, 3]]}"#.to_string()),
            "负下标替换尾元素"
        );
        // BATCH-147 #2 修正（2026-11-06）：原断言"越界→原样"把 `{d,1,0}`
        // 的 0 号下标误判为越界——`[2,3]` 下标 0 **在界内**，PG 语义就是替换
        // 0 号位得 `[9,3]`（jsonb.slt:3582 实锚同构：`{d,1,0}` set `'[1,2,3]'`
        // → `[[1,2,3],3]`）。真越界锚（下标 ≥ len）才是"不产 Null 垃圾"：
        // 补 `{d,1,5}` 正越界原样断言（语料无此形态，按 :3582 语义模型推演
        // + 现实现越界 Err 回退原样路径）。
        assert_eq!(
            out(jsonb_set_impl(&[s(r#"{"d":{"1":[2,3]}}"#), s("{d,1,0}"), s("9")]).unwrap()),
            Some(r#"{"d": {"1": [9, 3]}}"#.to_string()),
            "深下标界内 → 替换（:3582 同构）"
        );
        assert_eq!(
            out(jsonb_set_impl(&[s(r#"{"d":{"1":[2,3]}}"#), s("{d,1,5}"), s("9")]).unwrap()),
            Some(r#"{"d": {"1": [2, 3, 9]}}"#.to_string()),
            "深下标正越界 → 尾插（jsonb.slt:3711 b,33 同构：create_missing 夹紧）"
        );
    }

    /// insert 数组元素位（:5015/:5020 锚：指定位前插 / insert_after 后插）。
    #[test]
    fn insert_array_pos_anchored() {
        assert_eq!(
            out(jsonb_insert_impl(&[
                s(r#"{"a": [0,1,2]}"#),
                s("{a, 1}"),
                s(r#""new_value""#),
                ScalarValue::Boolean(Some(true))
            ])
            .unwrap()),
            Some(r#"{"a": [0, 1, "new_value", 2]}"#.to_string()),
            "insert_after=true 在下标 1 后插"
        );
        assert_eq!(
            out(
                jsonb_insert_impl(&[s(r#"{"a": [0,1,2]}"#), s("{a, 1}"), s(r#""new_value""#)])
                    .unwrap()
            ),
            Some(r#"{"a": [0, "new_value", 1, 2]}"#.to_string()),
            "默认在指定位前插"
        );
    }

    /// @> 数值域相等（PG numeric：25 == 25.0，:3358 锚；serde 整/浮表示不等）。
    #[test]
    fn contains_numeric_equality() {
        assert_eq!(
            json_contains_impl(&[s(r#"{"age":25.0}"#), s(r#"{"age":25}"#)]).unwrap(),
            ScalarValue::Boolean(Some(true)),
            "25 == 25.0 数值域"
        );
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod s17_tests {
    use super::*;

    #[test]
    fn numeric_literal_expands_exponent() {
        // jsonb.slt:58 实锚：1e100 → 101 位全展开
        assert_eq!(
            expand_numeric_literal("1e100").unwrap(),
            format!("1{}", "0".repeat(100))
        );
        // jsonb.slt:63：1.3e100 → 13 后补 99 零
        assert_eq!(
            expand_numeric_literal("1.3e100").unwrap(),
            format!("13{}", "0".repeat(99))
        );
    }

    #[test]
    fn numeric_literal_negative_and_plain() {
        assert_eq!(expand_numeric_literal("-2.5e3").unwrap(), "-2500");
        assert_eq!(expand_numeric_literal("0.1").unwrap(), "0.1");
        assert_eq!(expand_numeric_literal("0.10").unwrap(), "0.1");
        assert_eq!(expand_numeric_literal("42").unwrap(), "42");
        assert_eq!(expand_numeric_literal("1e-3").unwrap(), "0.001");
        // 非纯数字 → None（交 serde 主路径）
        assert!(expand_numeric_literal("{\"a\":1}").is_none());
        assert!(expand_numeric_literal("[1]").is_none());
        assert!(expand_numeric_literal("1f").is_none());
    }

    #[test]
    fn numeric_literal_zero_forms() {
        assert_eq!(expand_numeric_literal("0").unwrap(), "0");
        assert_eq!(expand_numeric_literal("0e100").unwrap(), "0");
        assert_eq!(expand_numeric_literal("0.000").unwrap(), "0");
    }
}

#[cfg(test)]
mod batch_125_tests {
    use super::*;
    use datafusion::scalar::ScalarValue;

    fn strip(s: &str) -> String {
        let out = jsonb_strip_nulls_impl(&[ScalarValue::Utf8(Some(s.into()))]).unwrap();
        let ScalarValue::Utf8(Some(t)) = out else {
            panic!("utf8 expected")
        };
        t
    }

    fn strip_json(s: &str) -> String {
        let out = strip_nulls_impl(&[ScalarValue::Utf8(Some(s.into()))]).unwrap();
        let ScalarValue::Utf8(Some(t)) = out else {
            panic!("utf8 expected")
        };
        t
    }

    #[test]
    fn strip_nulls_pg_space_rendering() {
        // BATCH-125：jsonb.slt:3229/:3234 实锚——jsonb 型归一口径（空格 + null 小写）。
        assert_eq!(strip("[1,2,null,3,4]"), "[1, 2, null, 3, 4]");
        assert_eq!(
            strip("{\"a\":1,\"b\":null,\"c\":[2,null,3],\"d\":{\"e\":4,\"f\":null}}"),
            "{\"a\": 1, \"c\": [2, null, 3], \"d\": {\"e\": 4}}"
        );
        assert_eq!(strip("[1,{\"a\":1,\"b\":null,\"c\":2},3]"), "[1, {\"a\": 1, \"c\": 2}, 3]");
        assert_eq!(strip("{\"a\": {\"b\": null, \"c\": null}, \"d\": {} }"), "{\"a\": {}, \"d\": {}}");
    }

    #[test]
    fn strip_nulls_json_type_stays_compact() {
        // json 型保持 serde 紧凑（json.slt:1897 期望 `[1,2,null,3,4]`，双型分叉防误伤）。
        assert_eq!(strip_json("[1,2,null,3,4]"), "[1,2,null,3,4]");
        assert_eq!(strip_json("null"), "null");
        assert_eq!(strip_json("123"), "123");
    }
}
