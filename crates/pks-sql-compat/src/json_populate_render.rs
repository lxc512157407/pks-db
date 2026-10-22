//! plan65 S16：`json[b]_populate_record(set)` 列值的 PG 类型化渲染。
//!
//! 背景：S6a 的 record UDTF 只按列名建 Utf8 列，值一律放 JSON 原文——
//! `SELECT ia FROM json_populate_record(NULL::jsrec, '{"ia": [1,"2",null,4]}')`
//! 期望 PG 的 int[] 文本 `{1,2,NULL,4}`，实际是 JSON 文本
//! `[1, "2", null, 4]`（json.slt:1072 实锚，int[] 族 ~28 条 + json/text/
//! char 列 ~10 条 mismatch，为 mismatch 池最大单簇）。
//!
//! 机制：改写层（df_jsonop `record_factor_impl`）把复合字段表的
//! 「列名 + PG 类型文本」编进提示（`__pks_cols2:<json>`，向后兼容旧
//! `__pks_cols:` 纯名清单）；UDTF `cols_table2` 按 PG 类型渲染：
//! - **数组族**（`int[]`/`int[][]`…，任意元素类型）：JSON 数组 → PG 数组
//!   文本——元素**递归**转标量文本（数字/布尔原样、字符串剥引号、null→NULL、
//!   对象/数组按 PG 嵌套 `{…}`），外层花括号、逗号分隔（嵌套数组每层同款，
//!   `[[1,2],[3,4]]` → `{{1,2},{3,4}}` 实锚）；空数组 `[]` → `{}`；
//! - **json 列**：值保 JSON 原文（`{"k":"v"}` 原样，json.slt:1067 锚）；
//! - **jsonb 列**：值按 jsonb 归一化渲染（键长序 + `": "`）；
//! - **text/char 列**：标量剥引号、数字/布尔原样（PG to_text 口径，字符串
//!   `"abc"` → `abc`，jsonb.slt:1826 `"123.45"` 实锚）；
//! - **数值列**：数字原样；**布尔**：t/f；**timestamp**：ISO 原文（会话时区
//!   渲染挂账——语料期望 asctime 形态在 `row(…)::jpop` 基行族，另批）。
//!
//! 暂不覆盖（诚实边界，保持现值）：复合类型列（rec jpop）、域类型列
//! （`js_int_array_1d` 等按 Custom 处理，元素渲染同基类型但**域校验**不做）。

use serde_json::Value;

/// 提示里的列描述。
#[derive(Debug, Clone, PartialEq)]
pub struct ColSpec {
    pub name: String,
    /// PG 类型文本（`int4`/`_int4`/`text`/`json`/`jsonb`/`char(10)`…）。
    pub pg_type: String,
}

/// `__pks_cols2:` 载荷编码（JSON 数组：[名, 类型] 对）。
pub fn encode_cols2(cols: &[ColSpec]) -> String {
    let pairs: Vec<Vec<&str>> = cols
        .iter()
        .map(|c| vec![c.name.as_str(), c.pg_type.as_str()])
        .collect();
    serde_json::to_string(&pairs).unwrap_or_else(|_| "[]".to_string())
}

/// `__pks_cols2:` 载荷解码。
pub fn decode_cols2(text: &str) -> Result<Vec<ColSpec>, String> {
    let pairs: Vec<Vec<String>> =
        serde_json::from_str(text).map_err(|e| format!("pks cols2 payload invalid: {e}"))?;
    Ok(pairs
        .into_iter()
        .filter_map(|p| {
            let mut it = p.into_iter();
            let name = it.next()?;
            let pg_type = it.next().unwrap_or_default();
            Some(ColSpec { name, pg_type })
        })
        .collect())
}

/// PG 类型是否数组（`_int4` 前缀或 `…[]` 后缀或语料 `_int4` 形态）。
pub fn is_pg_array(t: &str) -> bool {
    t.starts_with('_') || t.ends_with("[]")
}

/// JSON 值 → PG 类型化文本（record UDTF 列值渲染主入口）。
pub fn render_typed(v: &Value, pg_type: &str) -> Option<String> {
    if matches!(v, Value::Null) {
        return None;
    }
    if is_pg_array(pg_type) {
        return match v {
            // plan65 S16：字符串承载的 PG 数组文本（`{"ia": "{1,2,3}"}`，
            // json.slt:1088 实锚）——先按 PG 数组文本解析成元素序列再渲染。
            Value::String(s) => parse_pg_array_text(s).map(|elems| pg_elems_to_array(&elems)),
            Value::Array(items) => {
                // PG int[][] 列收 `[[], []]`：按列型维度校验全空 → `{}`（多维
                // 数组外层空 = 整体空，json.slt:1133/:1162 PG 实锚 `{}`）。
                // 「全空」递归判定（内层 [[],[]] 也算空）；非全空保持
                // JSON→PG 逐层渲染。
                if items.iter().all(|it| is_empty_json_array(it)) {
                    return Some("{}".to_string());
                }
                Some(json_to_pg_array(items))
            }
            _ => None,
        };
    }
    match pg_type {
        "json" => Some(v.to_string()),
        "jsonb" => Some(crate::jsonpath_functions::render_pg_jsonb(v)),
        "int2" | "int4" | "int8" | "float4" | "float8" | "numeric" => match v {
            Value::Number(n) => Some(n.to_string()),
            Value::String(s) => Some(s.clone()),
            _ => None,
        },
        "bool" => match v {
            Value::Bool(b) => Some(if *b { "t" } else { "f" }.to_string()),
            _ => None,
        },
        // timestamp 列：ISO/紧凑文本 → PG asctime（`Mon Dec 31 15:30:56 2012`，
        // json.slt:1022 基行族实锚；会话时区渲染挂账——基行族全 naive 无时区）。
        "timestamp" | "timestamptz" => match v {
            Value::String(s) => Some(render_pg_timestamp(s)),
            _ => None,
        },
        // text/bpchar/varchar 及未知类型：标量文本化（容器按
        // jsonb 渲染兜底——PG 对 text 列接 JSON 对象也是文本承载）。
        _ => match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            other => Some(crate::jsonpath_functions::render_pg_jsonb(other)),
        },
    }
}

/// timestamp 列值渲染：ISO/紧凑文本 → 微秒 → PG asctime；解析失败保原文
/// （诚实降级——语料外形态不造数据）。
fn render_pg_timestamp(s: &str) -> String {
    use pks_common::entity::extended_types::{ExtendedValue, format_timestamp_asctime};
    ExtendedValue::iso_ts_to_micros(s)
        .and_then(format_timestamp_asctime)
        .unwrap_or_else(|| s.to_string())
}

/// PG 数组文本（`{1,2,NULL}` / `{{1},{2}}`）→ 元素序列（字符串元素剥引号，
/// 嵌套花括号组按子文本保留）——只服务「JSON 字符串承载 PG 数组」的再解析，
/// 覆盖语料形态域（数字/NULL/嵌套数字组），引号转义的完整语法不做。
fn parse_pg_array_text(text: &str) -> Option<Vec<Value>> {
    let t = text.trim();
    let inner = t.strip_prefix('{')?.strip_suffix('}')?;
    if inner.trim().is_empty() {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut cur = String::new();
    for ch in inner.chars() {
        match ch {
            '{' => {
                depth += 1;
                cur.push(ch);
            }
            '}' => {
                depth -= 1;
                cur.push(ch);
            }
            ',' if depth == 0 => {
                push_pg_elem(&mut out, &cur);
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    push_pg_elem(&mut out, &cur);
    Some(out)
}

fn push_pg_elem(out: &mut Vec<Value>, raw: &str) {
    let s = raw.trim();
    if s.starts_with('{') && s.ends_with('}') {
        // 嵌套子组：保留原文本、按子数组递归（渲染时经 Value::Array 分支）。
        if let Some(elems) = parse_pg_array_text(s) {
            out.push(Value::Array(elems));
            return;
        }
    }
    if s.eq_ignore_ascii_case("null") {
        out.push(Value::Null);
    } else if let Ok(n) = s.parse::<i64>() {
        out.push(Value::Number(n.into()));
    } else {
        out.push(Value::String(s.to_string()));
    }
}

/// 元素序列 → PG 数组文本（复用 pg_elem_text 的引号规则）。
fn pg_elems_to_array(items: &[Value]) -> String {
    let inner: Vec<String> = items.iter().map(pg_elem_text).collect();
    format!("{{{}}}", inner.join(","))
}

/// JSON 数组元素 → PG 标量文本（递归；对象按 PG 复合文本近似——语料无此形态）。
fn pg_elem_text(v: &Value) -> String {
    match v {
        Value::Null => "NULL".to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::String(s) => {
            // PG 数组元素引号规则：含空白/引号/反斜杠/逗号/花括号须加引号；
            // 空串须加引号；纯标识符词裸放（{"1 ","2 "} 带尾空格须引号，
            // jsonb.slt:1802 实锚）。
            let needs = s.is_empty()
                || s.chars().any(|c| {
                    c.is_whitespace() || c == '"' || c == '\\' || c == ',' || c == '{' || c == '}'
                });
            if needs {
                format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                s.clone()
            }
        }
        Value::Array(items) => json_to_pg_array(items),
        Value::Object(_) => crate::jsonpath_functions::render_pg_jsonb(v),
    }
}

/// 递归判定「全空数组」（`[]` / `[[],[]]` / …）——多维空收缩用。
fn is_empty_json_array(v: &Value) -> bool {
    match v {
        Value::Array(a) => a.is_empty() || a.iter().all(is_empty_json_array),
        _ => false,
    }
}

/// JSON 数组 → PG 数组文本（`[1,2,null]` → `{1,2,NULL}`；嵌套递归）。
fn json_to_pg_array(items: &[Value]) -> String {
    let inner: Vec<String> = items.iter().map(pg_elem_text).collect();
    format!("{{{}}}", inner.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_column_asctime() {
        // json.slt:1022 基行族实锚：ISO → PG asctime
        assert_eq!(
            render_typed(&Value::String("2012-12-31 15:30:56".into()), "timestamp").unwrap(),
            "Mon Dec 31 15:30:56 2012"
        );
    }

    #[test]
    fn int_array_with_coercion_and_null() {
        // json.slt:1072 锚：字符串 "2" 强转 2、null 保 NULL
        let v: Value = serde_json::from_str(r#"[1, "2", null, 4]"#).unwrap();
        assert_eq!(
            render_typed(&v, "int[]").unwrap(),
            "{1,2,NULL,4}".to_string()
        );
    }

    #[test]
    fn nested_int_arrays() {
        let v: Value = serde_json::from_str(r#"[[1, 2], [3, 4]]"#).unwrap();
        assert_eq!(render_typed(&v, "int[][]").unwrap(), "{{1,2},{3,4}}");
        let empty: Value = serde_json::from_str(r#"[]"#).unwrap();
        assert_eq!(render_typed(&empty, "int[][]").unwrap(), "{}");
    }

    #[test]
    fn trailing_space_strings_quoted() {
        // jsonb.slt:1802 锚：char(10)[] 元素带尾空格须引号
        let v: Value = serde_json::from_str(r#"["1 ", "2 ", null, "4 "]"#).unwrap();
        assert_eq!(
            render_typed(&v, "char(10)[]").unwrap(),
            r#"{"1 ","2 ",NULL,"4 "}"#.to_string()
        );
    }

    #[test]
    fn json_column_keeps_raw_text() {
        let v: Value = serde_json::from_str(r#"{"k":"v"}"#).unwrap();
        assert_eq!(render_typed(&v, "json").unwrap(), r#"{"k":"v"}"#);
    }

    #[test]
    fn jsonb_column_normalizes() {
        let v: Value = serde_json::from_str(r#"{"bb":1,"a":2}"#).unwrap();
        let out = render_typed(&v, "jsonb").unwrap();
        assert!(out.starts_with("{\"a\":"), "got {out}");
    }

    #[test]
    fn text_column_unquotes() {
        let v: Value = serde_json::from_str(r#""123.45""#).unwrap();
        assert_eq!(render_typed(&v, "text").unwrap(), "123.45");
    }

    #[test]
    fn cols2_roundtrip() {
        let cols = vec![
            ColSpec {
                name: "ia".into(),
                pg_type: "_int4".into(),
            },
            ColSpec {
                name: "t".into(),
                pg_type: "text".into(),
            },
        ];
        assert_eq!(decode_cols2(&encode_cols2(&cols)).unwrap(), cols);
    }

    #[test]
    fn pg_array_text_payload_reparsed() {
        // json.slt:1088 锚：JSON 字符串承载 PG 数组文本再解析
        let v = Value::String("{1,2,3}".to_string());
        assert_eq!(render_typed(&v, "int4[]").unwrap(), "{1,2,3}");
        let nested = Value::String("{{1,2},{3,4}}".to_string());
        assert_eq!(render_typed(&nested, "int4[][]").unwrap(), "{{1,2},{3,4}}");
    }

    #[test]
    fn domain_type_underscore_prefix() {
        // _int4 前缀形态同走数组分支
        let v: Value = serde_json::from_str(r#"[1, "2", null]"#).unwrap();
        assert_eq!(render_typed(&v, "_int4").unwrap(), "{1,2,NULL}");
    }

    #[test]
    fn all_empty_nested_array_collapses() {
        // json.slt:1133/:1162 锚：int[][] 收 [[],[]] → {}（多维全空收缩）
        let v: Value = serde_json::from_str(r#"[[], []]"#).unwrap();
        assert_eq!(render_typed(&v, "int4[][]").unwrap(), "{}");
        let deep: Value = serde_json::from_str(r#"[[[], []], [[], []]]"#).unwrap();
        assert_eq!(render_typed(&deep, "int4[][][]").unwrap(), "{}");
        // 非全空不收缩
        let mixed: Value = serde_json::from_str(r#"[[1, 2], [3, 4]]"#).unwrap();
        assert_eq!(render_typed(&mixed, "int4[][]").unwrap(), "{{1,2},{3,4}}");
    }
}
