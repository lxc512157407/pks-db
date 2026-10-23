//! plan65 S14：子查询别名复合行折叠的 JSON 聚合
//! （`json_agg(q)` / `jsonb_agg(q)` / `array_to_json(array_agg(q), false)`）。
//!
//! 背景：DF 无复合行绑定——`q` 是子查询别名时裸引用报 `No field named q`
//! （json.slt 10 条 + jsonb.slt 1 条 query）。改写层
//! （`router/df_aliasrow.rs`）把调用展开为「列名清单常量 + 逐列引用」，
//! 本 UDAF 按列名逐行组对象、再聚成数组：
//! - `pks_json_agg_named`：json 紧凑口径（`{"b":1,"c":2}`，`json.slt:210` 实锚）；
//! - `pks_jsonb_agg_named`：jsonb 空格口径（`{"b": "a1", "c": 4}`，
//!   `jsonb.slt:282` 实锚）。
//!
//! 值渲染统一走 `pks_sql_compat::json_value_render`（List/Struct 递归、
//! json 保原文、jsonb 归一化、NaN 带引号）。零行输入 → NULL（PG 聚合口径）。

use std::sync::Arc;

use datafusion::arrow::array::{Array, ArrayRef, AsArray};
use datafusion::arrow::datatypes::{DataType, Field, FieldRef};
use datafusion::common::{DataFusionError, Result, ScalarValue};
use datafusion::logical_expr::function::{AccumulatorArgs, StateFieldsArgs};
use datafusion::logical_expr::{
    Accumulator, AggregateUDF, AggregateUDFImpl, Signature, Volatility,
};

use crate::sql_compat::json_value_render::{decode_names, render_named_object, render_text_array};

#[derive(Debug, Hash, Eq, PartialEq)]
struct JsonAggNamedUdaf {
    jsonb: bool,
    /// 元素间紧凑 `,`（array_to_json(array_agg(q),false) 专用）；缺省 = jsonb
    /// `", "` / json `", "`（plan68 跟簇：json_agg 分隔符 PG json.out 铁证带空格）。
    compact: bool,
    /// 元素间 `,\n`（array_to_json(,true) 专用：PG json.out 铁证元素间真换行，
    /// json.slt:215 期望块顶格 + 续行同构）。
    pretty: bool,
    signature: Signature,
}

impl JsonAggNamedUdaf {
    fn new(jsonb: bool) -> Self {
        Self {
            jsonb,
            compact: false,
            pretty: false,
            signature: Signature::variadic_any(Volatility::Immutable),
        }
    }

    /// array_to_json(array_agg(q),false) 专用：元素间 `,`（json.slt:210 锚），
    /// 与 json_agg 的 `, `（:371 锚，PG json.out 同）分名承载。
    fn new_compact() -> Self {
        Self {
            jsonb: false,
            compact: true,
            pretty: false,
            signature: Signature::variadic_any(Volatility::Immutable),
        }
    }

    /// array_to_json(array_agg(q),true) 专用：元素间 `,\n`（json.slt:215 锚，
    /// PG json.out 元素间真换行；fold 续行还原后 norm 等价 `, `）。
    fn new_pretty() -> Self {
        Self {
            jsonb: false,
            compact: false,
            pretty: true,
            signature: Signature::variadic_any(Volatility::Immutable),
        }
    }
}

impl AggregateUDFImpl for JsonAggNamedUdaf {
    fn name(&self) -> &str {
        if self.jsonb {
            "pks_jsonb_agg_named"
        } else if self.compact {
            "pks_json_agg_named_compact"
        } else if self.pretty {
            "pks_json_agg_named_pretty"
        } else {
            "pks_json_agg_named"
        }
    }

    fn signature(&self) -> &Signature {
        &self.signature
    }

    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Utf8)
    }

    fn state_fields(&self, _args: StateFieldsArgs) -> Result<Vec<FieldRef>> {
        Ok(vec![Arc::new(Field::new(
            "rows",
            DataType::List(Arc::new(Field::new("item", DataType::Utf8, true))),
            true,
        ))])
    }

    fn accumulator(&self, acc_args: AccumulatorArgs) -> Result<Box<dyn Accumulator>> {
        let names_expr = acc_args.exprs.first().ok_or_else(|| {
            DataFusionError::Plan("pks_json_agg_named requires names payload".to_string())
        })?;
        let names_text = literal_utf8(names_expr, acc_args.schema)?;
        let names = decode_names(&names_text).map_err(DataFusionError::Plan)?;
        Ok(Box::new(JsonAggNamedAcc {
            jsonb: self.jsonb,
            compact: self.compact,
            pretty: self.pretty,
            names,
            rows: Vec::new(),
        }))
    }
}

#[derive(Debug)]
struct JsonAggNamedAcc {
    jsonb: bool,
    /// 元素间紧凑 `,`（compact 变体；缺省 json/jsonb 均 `", "`）。
    compact: bool,
    /// 元素间 `,\n`（pretty 变体，array_to_json(,true)）。
    pretty: bool,
    names: Vec<String>,
    /// 每行已渲染的 JSON 对象文本（保输入序）。
    rows: Vec<String>,
}

impl Accumulator for JsonAggNamedAcc {
    fn update_batch(&mut self, values: &[ArrayRef]) -> Result<()> {
        let value_cols = values.get(1..).unwrap_or(&[]);
        if value_cols.len() != self.names.len() {
            return Err(DataFusionError::Execution(format!(
                "pks_json_agg_named arity mismatch: {} names vs {} value columns",
                self.names.len(),
                value_cols.len()
            )));
        }
        let n = value_cols.first().map(|a| a.len()).unwrap_or(0);
        for i in 0..n {
            let vals: Vec<ScalarValue> = value_cols
                .iter()
                .map(|col| ScalarValue::try_from_array(col, i))
                .collect::<Result<Vec<_>>>()?;
            self.rows
                .push(render_named_object(&self.names, &vals, self.jsonb));
        }
        Ok(())
    }

    fn merge_batch(&mut self, states: &[ArrayRef]) -> Result<()> {
        let Some(state) = states.first() else {
            return Ok(());
        };
        let Some(list) = state.as_list_opt::<i32>() else {
            return Ok(());
        };
        for i in 0..list.len() {
            if list.is_null(i) {
                continue;
            }
            let inner = list.value(i);
            for j in 0..inner.len() {
                if let ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) =
                    ScalarValue::try_from_array(&inner, j)?
                {
                    self.rows.push(s);
                }
            }
        }
        Ok(())
    }

    fn state(&mut self) -> Result<Vec<ScalarValue>> {
        let items: Vec<ScalarValue> = self
            .rows
            .iter()
            .map(|r| ScalarValue::Utf8(Some(r.clone())))
            .collect();
        Ok(vec![ScalarValue::List(ScalarValue::new_list(
            &items,
            &DataType::Utf8,
            true,
        ))])
    }

    fn evaluate(&mut self) -> Result<ScalarValue> {
        if self.rows.is_empty() {
            return Ok(ScalarValue::Utf8(None));
        }
        // plan68 跟簇：json_agg 元素间 `, `（PG json.out 铁证，json.slt:371 锚）；
        // compact 变体（array_to_json(,false)）与历史紧凑 `,`（json.slt:210 锚）；
        // pretty 变体（array_to_json(,true)）元素间 `,\n`（json.slt:215 锚，PG
        // json.out 元素间真换行）。
        if self.compact {
            return Ok(ScalarValue::Utf8(Some(render_text_array(
                &self.rows, false,
            ))));
        }
        let sep = if self.pretty { ",\n" } else { ", " };
        let joined = self.rows.join(sep);
        Ok(ScalarValue::Utf8(Some(format!("[{joined}]"))))
    }

    fn size(&self) -> usize {
        self.rows.iter().map(|r| r.len() + 24).sum()
    }
}

/// 第一参（列名清单）为字面量常量：在空 batch 上求值提取。
fn literal_utf8(
    expr: &Arc<dyn datafusion::physical_expr::PhysicalExpr>,
    schema: &datafusion::arrow::datatypes::Schema,
) -> Result<String> {
    use datafusion::logical_expr::ColumnarValue;
    let batch = datafusion::arrow::record_batch::RecordBatch::new_empty(Arc::new(schema.clone()));
    let cv = expr
        .evaluate(&batch)
        .map_err(|e| DataFusionError::Plan(format!("names payload evaluate: {e}")))?;
    match cv {
        ColumnarValue::Scalar(ScalarValue::Utf8(Some(s)))
        | ColumnarValue::Scalar(ScalarValue::LargeUtf8(Some(s))) => Ok(s),
        other => Err(DataFusionError::Plan(format!(
            "pks_json_agg_named names payload must be a text literal (got {other:?})"
        ))),
    }
}

/// 注册两聚合（改写层按名引用）。
pub fn register_pg_row_json_aggs(ctx: &datafusion::prelude::SessionContext) {
    ctx.register_udaf(AggregateUDF::from(JsonAggNamedUdaf::new(false)));
    ctx.register_udaf(AggregateUDF::from(JsonAggNamedUdaf::new(true)));
    ctx.register_udaf(AggregateUDF::from(JsonAggNamedUdaf::new_compact()));
    ctx.register_udaf(AggregateUDF::from(JsonAggNamedUdaf::new_pretty()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use datafusion::arrow::array::{Int64Array, StringArray};

    fn acc(jsonb: bool) -> JsonAggNamedAcc {
        JsonAggNamedAcc {
            jsonb,
            compact: false,
            names: vec!["b".to_string(), "c".to_string()],
            rows: Vec::new(),
        }
    }

    fn batch(b: Vec<Option<&str>>, c: Vec<Option<i64>>) -> Vec<ArrayRef> {
        vec![
            Arc::new(StringArray::from(vec![None::<&str>; b.len()])) as ArrayRef,
            Arc::new(StringArray::from(b)) as ArrayRef,
            Arc::new(Int64Array::from(c)) as ArrayRef,
        ]
    }

    #[test]
    fn json_agg_compact_objects() {
        let mut a = acc(false);
        a.update_batch(&batch(vec![Some("a1"), Some("a2")], vec![Some(4), Some(5)]))
            .unwrap();
        assert_eq!(
            a.evaluate().unwrap(),
            ScalarValue::Utf8(Some(
                "[{\"b\":\"a1\",\"c\":4}, {\"b\":\"a2\",\"c\":5}]".to_string()
            )),
            "plan68 跟簇：json_agg 元素间 `, `（PG json.out 铁证，json.slt:371 锚）"
        );
    }

    #[test]
    fn jsonb_agg_spaced_objects() {
        let mut a = acc(true);
        a.update_batch(&batch(vec![Some("a1")], vec![Some(4)]))
            .unwrap();
        assert_eq!(
            a.evaluate().unwrap(),
            ScalarValue::Utf8(Some("[{\"b\": \"a1\", \"c\": 4}]".to_string()))
        );
    }

    #[test]
    fn zero_rows_is_null() {
        let mut a = acc(false);
        assert_eq!(a.evaluate().unwrap(), ScalarValue::Utf8(None));
    }

    #[test]
    fn state_merge_roundtrip() {
        let mut a = acc(false);
        a.update_batch(&batch(vec![Some("a1")], vec![Some(1)]))
            .unwrap();
        let st = a.state().unwrap();
        let arrays: Vec<ArrayRef> = st.iter().map(|s| s.to_array().unwrap()).collect();
        let mut b = acc(false);
        b.merge_batch(&arrays).unwrap();
        b.update_batch(&batch(vec![Some("a2")], vec![Some(2)]))
            .unwrap();
        assert_eq!(
            b.evaluate().unwrap(),
            ScalarValue::Utf8(Some(
                "[{\"b\":\"a1\",\"c\":1}, {\"b\":\"a2\",\"c\":2}]".to_string()
            ))
        );
    }
}
