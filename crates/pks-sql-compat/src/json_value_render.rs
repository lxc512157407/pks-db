//! plan65 S14：`ScalarValue` → PG JSON 文本渲染（json 紧凑 / jsonb 空格口径）。
//!
//! 语义来源与语料实锚：
//! - **json（非 b）保原文**：合法 JSON 文本原样透传（`json.slt:404` 实锚：
//!   `{"a":1,"b": [2,3,4,"d","e","f"]}` 内部空白原样保留）；非 JSON 文本 →
//!   JSON 字符串字面量（PG `to_json(text)` 口径）。
//! - **jsonb 归一化**：文本先解析再按 PG jsonb 口径重渲染（键长序 + `": "`，
//!   见 `jsonpath_functions::render_pg_jsonb`）。
//! - **匿名 record**（`ROW(...)` 承载的 Struct）键名按位置 `f1..fN`
//!   （PG record `to_json` 口径；`json.slt:222` z 列
//!   `{"f1":1,"f2":[1,2,3]}` 实锚）。
//! - **非有限浮点**（NaN/±Infinity）→ 带引号字符串（JSON 语法不承载；
//!   `json.slt:386` `{"float8field":"NaN"}` 实锚）。
//! - **List 单行承载**：DF 的 `ScalarValue::List` 是「一行多元素」形态
//!   （`arr.len()==1`，元素在 `value(0)`），内层再逐元素递归。
//!
//! 两口径分隔符：json → `,` / `:`（紧凑）；jsonb → `, ` / `: `。

use datafusion::arrow::array::{Array, AsArray};
use datafusion::common::ScalarValue;

use crate::jsonpath_functions::render_pg_jsonb;

/// JSON 字符串字面量（键名与文本值共用；序列化失败退化为空串引号）。
pub fn json_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

fn sep(jsonb: bool) -> &'static str {
    if jsonb { ", " } else { "," }
}

fn kv_sep(jsonb: bool) -> &'static str {
    if jsonb { ": " } else { ":" }
}

/// 标量/嵌套值 → JSON 文本（单值，非数组）。
pub fn render_scalar_value(v: &ScalarValue, jsonb: bool) -> String {
    match v {
        ScalarValue::Null
        | ScalarValue::Utf8(None)
        | ScalarValue::LargeUtf8(None)
        | ScalarValue::Utf8View(None)
        | ScalarValue::Int8(None)
        | ScalarValue::Int16(None)
        | ScalarValue::Int32(None)
        | ScalarValue::Int64(None)
        | ScalarValue::UInt8(None)
        | ScalarValue::UInt16(None)
        | ScalarValue::UInt32(None)
        | ScalarValue::UInt64(None)
        | ScalarValue::Float32(None)
        | ScalarValue::Float64(None)
        | ScalarValue::Boolean(None) => "null".to_string(),
        ScalarValue::Utf8(Some(s))
        | ScalarValue::LargeUtf8(Some(s))
        | ScalarValue::Utf8View(Some(s)) => render_text_value(s, jsonb),
        ScalarValue::Boolean(Some(b)) => b.to_string(),
        ScalarValue::Int8(Some(i)) => i.to_string(),
        ScalarValue::Int16(Some(i)) => i.to_string(),
        ScalarValue::Int32(Some(i)) => i.to_string(),
        ScalarValue::Int64(Some(i)) => i.to_string(),
        ScalarValue::UInt8(Some(i)) => i.to_string(),
        ScalarValue::UInt16(Some(i)) => i.to_string(),
        ScalarValue::UInt32(Some(i)) => i.to_string(),
        ScalarValue::UInt64(Some(i)) => i.to_string(),
        ScalarValue::Float32(Some(f)) => render_number(*f as f64),
        ScalarValue::Float64(Some(f)) => render_number(*f),
        ScalarValue::List(arr) => {
            // 单行承载：元素在 value(0)；多行形态（非常态）逐行当元素。
            if arr.len() == 1 {
                render_array_items(arr.value(0).as_ref(), jsonb)
            } else {
                let mut out = String::from("[");
                for i in 0..arr.len() {
                    if i > 0 {
                        out.push_str(sep(jsonb));
                    }
                    match ScalarValue::try_from_array(arr.as_ref(), i) {
                        Ok(sv) => out.push_str(&render_scalar_value(&sv, jsonb)),
                        Err(_) => out.push_str("null"),
                    }
                }
                out.push(']');
                out
            }
        }
        ScalarValue::Struct(arr) => {
            let mut out = String::from("{");
            for i in 0..arr.num_columns() {
                if i > 0 {
                    out.push_str(sep(jsonb));
                }
                out.push_str(&json_quote(&format!("f{}", i + 1)));
                out.push_str(kv_sep(jsonb));
                let sv = if arr.len() > 0 {
                    ScalarValue::try_from_array(arr.column(i).as_ref(), 0)
                        .unwrap_or(ScalarValue::Null)
                } else {
                    ScalarValue::Null
                };
                out.push_str(&render_scalar_value(&sv, jsonb));
            }
            out.push('}');
            out
        }
        other => match other.cast_to(&datafusion::arrow::datatypes::DataType::Utf8) {
            Ok(ScalarValue::Utf8(Some(s))) => json_quote(&s),
            _ => "null".to_string(),
        },
    }
}

fn render_text_value(s: &str, jsonb: bool) -> String {
    match serde_json::from_str::<serde_json::Value>(s) {
        Ok(parsed) if jsonb => render_pg_jsonb(&parsed),
        // json 类型保原文（含内部空白/键序）。
        Ok(_) => s.to_string(),
        Err(_) => json_quote(s),
    }
}

fn render_number(f: f64) -> String {
    if f.is_finite() {
        format!("{f}")
    } else if f.is_nan() {
        json_quote("NaN")
    } else if f == f64::INFINITY {
        json_quote("Infinity")
    } else {
        json_quote("-Infinity")
    }
}

fn render_array_items(child: &dyn Array, jsonb: bool) -> String {
    let mut out = String::from("[");
    for j in 0..child.len() {
        if j > 0 {
            out.push_str(sep(jsonb));
        }
        let sv = ScalarValue::try_from_array(child, j).unwrap_or(ScalarValue::Null);
        out.push_str(&render_scalar_value(&sv, jsonb));
    }
    out.push(']');
    out
}

/// 命名对象：`{ "name1": v1, ... }`（jsonb）或 `{"name1":v1,...}`（json）。
/// 键序 = 传入顺序（PG 聚合/复合行保列序）。
pub fn render_named_object(names: &[String], values: &[ScalarValue], jsonb: bool) -> String {
    let mut out = String::from("{");
    for (i, (name, v)) in names.iter().zip(values.iter()).enumerate() {
        if i > 0 {
            out.push_str(sep(jsonb));
        }
        out.push_str(&json_quote(name));
        out.push_str(kv_sep(jsonb));
        out.push_str(&render_scalar_value(v, jsonb));
    }
    out.push('}');
    out
}

/// JSON 数组：元素为已渲染的行/值文本（`[{"a":1},…]`）。
pub fn render_text_array(items: &[String], jsonb: bool) -> String {
    let mut out = String::from("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(sep(jsonb));
        }
        out.push_str(item);
    }
    out.push(']');
    out
}

/// 列名清单编码（改写层把子查询别名列名编成 JSON 数组文本常量传给 UDF/UDAF；
/// 列名可含空格/大小写/引号，JSON 编码是唯一安全承载）。
pub fn encode_names(names: &[String]) -> String {
    serde_json::to_string(names).unwrap_or_else(|_| "[]".to_string())
}

/// 列名清单解码（UDF/UDAF 入口）。
pub fn decode_names(text: &str) -> Result<Vec<String>, String> {
    serde_json::from_str::<Vec<String>>(text)
        .map_err(|e| format!("pks named-json names payload invalid: {e}"))
}

/// 数组元素渲染辅助：List 的 `value(i)` 在部分形态下是 ListArray（嵌套数组），
/// 统一交给 `ScalarValue::try_from_array` 递归处理。
pub fn list_element_scalar(arr: &dyn Array, idx: usize) -> ScalarValue {
    ScalarValue::try_from_array(arr, idx).unwrap_or(ScalarValue::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sv_list_ints(nums: &[i64]) -> ScalarValue {
        let vals: Vec<ScalarValue> = nums.iter().map(|n| ScalarValue::Int64(Some(*n))).collect();
        ScalarValue::List(ScalarValue::new_list(
            &vals,
            &datafusion::arrow::datatypes::DataType::Int64,
            true,
        ))
    }

    #[test]
    fn json_compact_vs_jsonb_spaced_list() {
        let v = sv_list_ints(&[1, 2, 3]);
        assert_eq!(render_scalar_value(&v, false), "[1,2,3]");
        assert_eq!(render_scalar_value(&v, true), "[1, 2, 3]");
    }

    #[test]
    fn json_text_value_preserved_verbatim() {
        // json.slt:404 实锚：json 保原文（内部空白不动）
        let v = ScalarValue::Utf8(Some("{\"a\":1,\"b\": [2,3]}".into()));
        assert_eq!(render_scalar_value(&v, false), "{\"a\":1,\"b\": [2,3]}");
        // jsonb 归一化（键长序 + ": "）
        let jb = render_scalar_value(&v, true);
        assert!(jb.contains("\"b\": [2, 3]"), "got {jb}");
    }

    #[test]
    fn non_finite_float_quoted() {
        let v = ScalarValue::Float64(Some(f64::NAN));
        assert_eq!(render_scalar_value(&v, false), "\"NaN\"");
    }

    #[test]
    fn named_object_preserves_order_and_spacing() {
        let names = vec!["b".to_string(), "c".to_string()];
        let vals = vec![
            ScalarValue::Utf8(Some("a1".into())),
            ScalarValue::Int64(Some(4)),
        ];
        assert_eq!(
            render_named_object(&names, &vals, false),
            "{\"b\":\"a1\",\"c\":4}"
        );
        assert_eq!(
            render_named_object(&names, &vals, true),
            "{\"b\": \"a1\", \"c\": 4}"
        );
    }

    #[test]
    fn names_roundtrip() {
        let names = vec!["float8field".to_string(), "带 空格".to_string()];
        assert_eq!(decode_names(&encode_names(&names)).unwrap(), names);
    }
}
