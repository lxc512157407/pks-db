//! PG `json_object_agg` / `jsonb_object_agg` 聚合补齐（plan65 S13）。
//!
//! 背景：json/jsonb.slt 共 8 条 query + 1 条 statement error 落在
//! `Invalid function 'json[b]_object_agg'` 指纹（jsonb 5 / json 3）。DF 55
//! 无对应内置聚合，按 `AggregateUDFImpl` 自带累加器补齐。
//!
//! 语义（对齐 PG 文档与语料实锚）：
//! - key 任意标量类型，按文本强转（`jsonb_object_agg(1, …)` → `"1"`）；
//! - key 为 NULL 的行**跳过**（`jsonb.slt:1214` 实锚：插入 name=NULL 行后
//!   输出不变）；全部 key 为 NULL / 零输入 → 聚合结果 NULL（PG finalfn
//!   空对象口径）；
//! - value 为 NULL → JSON `null`；
//! - 两参皆为裸 `NULL` 字面量时 PG 在**多态解析期**报错
//!   （`could not determine polymorphic type because input has type unknown`，
//!   `jsonb.slt:1185` statement error 实锚）——本实现按 key 实参静态类型
//!   为 `Null` 判定，planning 期返回同口径错误；
//! - 键值对**保插入序**（PG 聚合不重排；`jsonb.slt:1206` 三键实锚）；
//! - `DISTINCT` 由累加器按（key,value）对去重（DF 对 UDAF 不下推去重）。
//!
//! 输出格式（两类型不同，不可别名复用）：
//! - `jsonb_object_agg`：`{"k": v, …}` 紧凑花括号 + `": "`（jsonb 标量渲染
//!   口径；value 为合法 JSON 时按 jsonb 归一化重渲染）；
//! - `json_object_agg`：`{ "k" : v, … }` 花括号内侧空格 + `" : "`（PG
//!   json.c:json_object_agg_finalfn 的 appendStringInfoString("{ ") 口径）；
//!   value 为合法 JSON 时**原样透传**（json 类型不归一化）。
//!
//! 诚实边界：引擎层 json/jsonb 均映射 Arrow Utf8，聚合内无法区分
//! 「json 列」与「text 列」——value 按「合法 JSON 文本透传，否则当字符串」
//! 的既有启发式（同 jsonb_build_object，见 S10 批）处理：text 列里恰好是
//! 合法 JSON 的形态会被当 JSON 透传（PG to_json(text) 应加引号），语料无该
//! 形态。

use std::collections::HashSet;
use std::sync::Arc;

use datafusion::arrow::array::{Array, ArrayRef, AsArray};
use datafusion::arrow::datatypes::{DataType, Field, FieldRef};
use datafusion::common::{DataFusionError, Result, ScalarValue};
use datafusion::logical_expr::function::{AccumulatorArgs, StateFieldsArgs};
use datafusion::logical_expr::{
    Accumulator, AggregateUDF, AggregateUDFImpl, Signature, Volatility,
};

use crate::sql_compat::jsonpath_functions::render_pg_jsonb;

/// 两变体共用实现：`jsonb = true` 走 jsonb 紧凑渲染，`false` 走 json 透传。
#[derive(Debug, Hash, Eq, PartialEq)]
struct JsonObjectAggUdaf {
    jsonb: bool,
    signature: Signature,
}

impl JsonObjectAggUdaf {
    fn new(jsonb: bool) -> Self {
        Self {
            jsonb,
            signature: Signature::variadic_any(Volatility::Immutable),
        }
    }
}

impl AggregateUDFImpl for JsonObjectAggUdaf {
    fn name(&self) -> &str {
        if self.jsonb {
            "jsonb_object_agg"
        } else {
            "json_object_agg"
        }
    }

    fn signature(&self) -> &Signature {
        &self.signature
    }

    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Utf8)
    }

    fn state_fields(&self, _args: StateFieldsArgs) -> Result<Vec<FieldRef>> {
        let item = Field::new("item", DataType::Utf8, true);
        Ok(vec![
            Arc::new(Field::new(
                "keys",
                DataType::List(Arc::new(item.clone())),
                true,
            )),
            Arc::new(Field::new("values", DataType::List(Arc::new(item)), true)),
        ])
    }

    fn accumulator(&self, acc_args: AccumulatorArgs) -> Result<Box<dyn Accumulator>> {
        // PG 多态解析口径：两参皆 unknown 时 `could not determine
        // polymorphic type because input has type unknown`（jsonb.slt:1185
        // statement error）。DF 把裸 NULL 字面量落到 Null 类型，此处等价判定。
        if let Some(key_field) = acc_args.expr_fields.first()
            && matches!(key_field.data_type(), DataType::Null)
        {
            return Err(DataFusionError::Plan(
                "could not determine polymorphic type because input has type unknown".to_string(),
            ));
        }
        Ok(Box::new(JsonObjectAggAcc {
            jsonb: self.jsonb,
            pairs: Vec::new(),
            seen: if acc_args.is_distinct {
                Some(HashSet::new())
            } else {
                None
            },
        }))
    }
}

#[derive(Debug)]
struct JsonObjectAggAcc {
    jsonb: bool,
    /// (key_text, value_json_text)，保插入序。
    pairs: Vec<(String, String)>,
    /// `DISTINCT` 去重集（DF 对 UDAF 不做执行器级去重）。
    seen: Option<HashSet<(String, String)>>,
}

impl JsonObjectAggAcc {
    fn push_pair(&mut self, key: String, value_json: String) {
        if let Some(seen) = &mut self.seen
            && !seen.insert((key.clone(), value_json.clone()))
        {
            return;
        }
        self.pairs.push((key, value_json));
    }
}

impl Accumulator for JsonObjectAggAcc {
    fn update_batch(&mut self, values: &[ArrayRef]) -> Result<()> {
        let (Some(keys), Some(vals)) = (values.first(), values.get(1)) else {
            return Ok(());
        };
        for i in 0..keys.len() {
            if keys.is_null(i) {
                // NULL key：跳过该行（PG 聚合语义）。
                continue;
            }
            let key_sv = ScalarValue::try_from_array(keys, i)?;
            let key_text = match key_sv.cast_to(&DataType::Utf8)? {
                ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => s,
                other => {
                    return Err(DataFusionError::Execution(format!(
                        "object_agg key must be scalar-castable to text (got {other:?})"
                    )));
                }
            };
            let val_sv = ScalarValue::try_from_array(vals, i)?;
            let value_json = value_to_json_text(&val_sv, self.jsonb)?;
            self.push_pair(key_text, value_json);
        }
        Ok(())
    }

    fn merge_batch(&mut self, states: &[ArrayRef]) -> Result<()> {
        let mut keys: Vec<String> = Vec::new();
        let mut vals: Vec<String> = Vec::new();
        for (idx, state) in states.iter().enumerate().take(2) {
            let Some(list) = state.as_list_opt::<i32>() else {
                continue;
            };
            for i in 0..list.len() {
                if list.is_null(i) {
                    continue;
                }
                let inner = list.value(i);
                let out = if idx == 0 { &mut keys } else { &mut vals };
                for j in 0..inner.len() {
                    if inner.is_null(j) {
                        continue;
                    }
                    if let ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) =
                        ScalarValue::try_from_array(&inner, j)?
                    {
                        out.push(s);
                    }
                }
            }
        }
        for (k, v) in keys.into_iter().zip(vals) {
            self.push_pair(k, v);
        }
        Ok(())
    }

    fn state(&mut self) -> Result<Vec<ScalarValue>> {
        let key_sv: Vec<ScalarValue> = self
            .pairs
            .iter()
            .map(|(k, _)| ScalarValue::Utf8(Some(k.clone())))
            .collect();
        let val_sv: Vec<ScalarValue> = self
            .pairs
            .iter()
            .map(|(_, v)| ScalarValue::Utf8(Some(v.clone())))
            .collect();
        Ok(vec![
            ScalarValue::List(ScalarValue::new_list(&key_sv, &DataType::Utf8, true)),
            ScalarValue::List(ScalarValue::new_list(&val_sv, &DataType::Utf8, true)),
        ])
    }

    fn evaluate(&mut self) -> Result<ScalarValue> {
        if self.pairs.is_empty() {
            // 零有效键值对（空输入 / 全 NULL key）：PG finalfn 返回 NULL。
            return Ok(ScalarValue::Utf8(None));
        }
        let body = self.pairs.iter().map(|(k, v)| {
            let key = json_quote(k);
            if self.jsonb {
                format!("{key}: {v}")
            } else {
                format!("{key} : {v}")
            }
        });
        let joined = body.collect::<Vec<_>>().join(", ");
        let out = if self.jsonb {
            format!("{{{joined}}}")
        } else {
            format!("{{ {joined} }}")
        };
        Ok(ScalarValue::Utf8(Some(out)))
    }

    fn size(&self) -> usize {
        let pairs: usize = self
            .pairs
            .iter()
            .map(|(k, v)| k.len() + v.len() + std::mem::size_of::<(String, String)>())
            .sum();
        pairs + self.seen.as_ref().map_or(0, |s| s.capacity() * 32)
    }
}

/// 聚合 value → JSON 文本。
/// - NULL（任意 Arrow 类型的 NULL 槽）→ `null`；
/// - 文本：合法 JSON 原样/归一化（jsonb）承载，否则 JSON 字符串字面量；
/// - 数值/布尔 → JSON 字面量；
/// - 其余类型：cast 文本后按文本口径（PG to_json 对未建模类型给字符串）。
fn value_to_json_text(v: &ScalarValue, jsonb: bool) -> Result<String> {
    let text = match v {
        ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
            return Ok(json_value_from_text(s, jsonb));
        }
        ScalarValue::Utf8(None) | ScalarValue::LargeUtf8(None) | ScalarValue::Null => {
            return Ok("null".to_string());
        }
        ScalarValue::Boolean(Some(b)) => b.to_string(),
        ScalarValue::Boolean(None) => return Ok("null".to_string()),
        ScalarValue::Int8(Some(i)) => i.to_string(),
        ScalarValue::Int16(Some(i)) => i.to_string(),
        ScalarValue::Int32(Some(i)) => i.to_string(),
        ScalarValue::Int64(Some(i)) => i.to_string(),
        ScalarValue::UInt8(Some(i)) => i.to_string(),
        ScalarValue::UInt16(Some(i)) => i.to_string(),
        ScalarValue::UInt32(Some(i)) => i.to_string(),
        ScalarValue::UInt64(Some(i)) => i.to_string(),
        ScalarValue::Float32(Some(f)) => json_number(*f as f64),
        ScalarValue::Float64(Some(f)) => json_number(*f),
        ScalarValue::Int8(None)
        | ScalarValue::Int16(None)
        | ScalarValue::Int32(None)
        | ScalarValue::Int64(None)
        | ScalarValue::UInt8(None)
        | ScalarValue::UInt16(None)
        | ScalarValue::UInt32(None)
        | ScalarValue::UInt64(None)
        | ScalarValue::Float32(None)
        | ScalarValue::Float64(None) => return Ok("null".to_string()),
        other => match other.cast_to(&DataType::Utf8)? {
            ScalarValue::Utf8(Some(s)) => json_quote(&s),
            _ => return Ok("null".to_string()),
        },
    };
    Ok(text)
}

/// 文本 value：合法 JSON → jsonb 重渲染（归一键序/空白）或 json 原样透传；
/// 非 JSON → JSON 字符串字面量（PG to_json(text) 口径）。
fn json_value_from_text(s: &str, jsonb: bool) -> String {
    match serde_json::from_str::<serde_json::Value>(s) {
        Ok(v) if jsonb => render_pg_jsonb(&v),
        Ok(_) => s.to_string(),
        Err(_) => json_quote(s),
    }
}

fn json_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "null".to_string())
}

/// 浮点 JSON 字面量：非有限值（NaN/±Infinity）PG 输出带引号字符串
/// （`to_json('NaN'::float8)` → `"NaN"`），JSON 语法本身不承载。
fn json_number(f: f64) -> String {
    if f.is_finite() {
        format!("{f}")
    } else {
        json_quote(&f.to_string())
    }
}

/// 注册两聚合到会话（`json_object_agg` / `jsonb_object_agg`）。
pub fn register_pg_json_object_aggs(ctx: &datafusion::prelude::SessionContext) {
    ctx.register_udaf(AggregateUDF::from(JsonObjectAggUdaf::new(false)));
    ctx.register_udaf(AggregateUDF::from(JsonObjectAggUdaf::new(true)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use datafusion::arrow::array::{Int64Array, StringArray};
    use std::sync::Arc;

    fn acc(jsonb: bool) -> JsonObjectAggAcc {
        JsonObjectAggAcc {
            jsonb,
            pairs: Vec::new(),
            seen: None,
        }
    }

    fn text_col(vals: Vec<Option<&str>>) -> ArrayRef {
        Arc::new(StringArray::from(vals))
    }

    fn int_col(vals: Vec<Option<i64>>) -> ArrayRef {
        Arc::new(Int64Array::from(vals))
    }

    #[test]
    fn jsonb_object_agg_basic_and_formatting() {
        let mut a = acc(true);
        a.update_batch(&[int_col(vec![Some(1)]), text_col(vec![None])])
            .unwrap();
        assert_eq!(
            a.evaluate().unwrap(),
            ScalarValue::Utf8(Some("{\"1\": null}".to_string()))
        );
    }

    #[test]
    fn json_object_agg_uses_spaced_braces() {
        let mut a = acc(false);
        a.update_batch(&[
            text_col(vec![Some("t15"), Some("t16")]),
            text_col(vec![Some("GE1043"), Some("GE1043")]),
        ])
        .unwrap();
        assert_eq!(
            a.evaluate().unwrap(),
            ScalarValue::Utf8(Some(
                "{ \"t15\" : \"GE1043\", \"t16\" : \"GE1043\" }".to_string()
            ))
        );
    }

    #[test]
    fn null_keys_are_skipped() {
        let mut a = acc(true);
        a.update_batch(&[
            text_col(vec![Some("a"), None, Some("b")]),
            text_col(vec![Some("one"), Some("x"), Some("two")]),
        ])
        .unwrap();
        assert_eq!(
            a.evaluate().unwrap(),
            ScalarValue::Utf8(Some("{\"a\": \"one\", \"b\": \"two\"}".to_string()))
        );
    }

    #[test]
    fn all_null_keys_yield_null() {
        let mut a = acc(true);
        a.update_batch(&[text_col(vec![None]), text_col(vec![Some("x")])])
            .unwrap();
        assert_eq!(a.evaluate().unwrap(), ScalarValue::Utf8(None));
    }

    #[test]
    fn distinct_pairs_dedup() {
        let mut a = JsonObjectAggAcc {
            jsonb: true,
            pairs: Vec::new(),
            seen: Some(HashSet::new()),
        };
        a.update_batch(&[
            text_col(vec![Some("a"), Some("a")]),
            text_col(vec![Some("abc"), Some("abc")]),
        ])
        .unwrap();
        assert_eq!(
            a.evaluate().unwrap(),
            ScalarValue::Utf8(Some("{\"a\": \"abc\"}".to_string()))
        );
    }

    #[test]
    fn nested_json_passthrough_matches_corpus() {
        // json.slt:1678 内层 json_build_object 输出（" : " 口径）透传 + 外层空格花括号
        let mut a = acc(false);
        a.update_batch(&[
            int_col(vec![Some(847001)]),
            text_col(vec![Some("{\"name\" : \"t15\", \"type\" : \"GE1043\"}")]),
        ])
        .unwrap();
        assert_eq!(
            a.evaluate().unwrap(),
            ScalarValue::Utf8(Some(
                "{ \"847001\" : {\"name\" : \"t15\", \"type\" : \"GE1043\"} }".to_string()
            ))
        );
    }

    #[test]
    fn state_merge_roundtrip() {
        let mut a = acc(true);
        a.update_batch(&[text_col(vec![Some("a")]), text_col(vec![Some("one")])])
            .unwrap();
        let st = a.state().unwrap();
        let arrays: Vec<ArrayRef> = st.iter().map(|s| s.to_array().unwrap()).collect();
        let mut b = acc(true);
        b.merge_batch(&arrays).unwrap();
        b.update_batch(&[text_col(vec![Some("b")]), text_col(vec![Some("two")])])
            .unwrap();
        assert_eq!(
            b.evaluate().unwrap(),
            ScalarValue::Utf8(Some("{\"a\": \"one\", \"b\": \"two\"}".to_string()))
        );
    }
}
