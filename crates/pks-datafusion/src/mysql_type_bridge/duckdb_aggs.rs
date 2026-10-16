//! DuckDB 专有聚合补齐（plan63 duckdb 线方案 B 第二刀，2026-10-16）：
//! `quantile_disc(x, frac)` 与 `approx_top_k(x, k)`。
//!
//! 背景：duckdb-slt 同文件重跑实锚——batch4（strftime/printf 族）收编后，
//! 残余 exec_err 指纹第一名即 `quantile_disc`（52 条，全在
//! test_quantile_disc.test）+ `approx_top_k`（5 条，approx_top_k.test）。
//!
//! 语义（对齐 DuckDB 文档）：
//! - `quantile_disc(x, frac)`：精确离散分位——排序后取第
//!   `floor(frac * N)` 位（0 起；DuckDB 口径 frac*N 向下取整，
//!   0.5/万行取第 5000 位即 SQL 期望 4999 实锚）。与 PG
//!   `percentile_disc`（ceil、1 起）不同实现文件，不共用偏移。
//! - `approx_top_k(x, k)`：频次 top-k 值列表（按频次降序；平票按值序），
//!   返回 `List(x)`。精确实现（"approx" 名义下语料期望可对拍：频次
//!   完全可数场景精确解=近似解）。
//!
//! 实现策略：Accumulator 攒 `Vec<ScalarValue>`（与 ordered_set_udaf 同款
//! 全量驻留口径），evaluate 时排序求值。state=List，merge 全量合并。

use std::sync::Arc;

use datafusion::arrow::array::{Array, ArrayRef};
use datafusion::arrow::datatypes::{DataType, Field, FieldRef};
use datafusion::common::{Result, ScalarValue};
use datafusion::logical_expr::function::{AccumulatorArgs, StateFieldsArgs};
use datafusion::logical_expr::{
    Accumulator, AggregateUDF, AggregateUDFImpl, Signature, Volatility,
};

/// 共用累积器：全量收集，evaluate 按形态求值。
#[derive(Debug)]
enum DuckAggKind {
    /// 离散分位（frac 由构造期字面量提取）
    QuantileDisc(f64),
    /// 频次 top-k（k 由构造期字面量提取）
    ApproxTopK(usize),
}

#[derive(Debug)]
struct DuckAggAcc {
    values: Vec<ScalarValue>,
    kind: DuckAggKind,
    item_type: DataType,
}

impl Accumulator for DuckAggAcc {
    fn update_batch(&mut self, values: &[ArrayRef]) -> Result<()> {
        // 首参 = 聚合列；第二参（frac/k）是常量列，构造期已提取
        let Some(arr) = values.first() else {
            return Ok(());
        };
        for i in 0..arr.len() {
            self.values.push(ScalarValue::try_from_array(arr, i)?);
        }
        Ok(())
    }

    fn evaluate(&mut self) -> Result<ScalarValue> {
        // DuckDB 聚合忽略 null 输入（两函数同口径）
        let mut vals: Vec<ScalarValue> = self
            .values
            .iter()
            .filter(|v| !v.is_null())
            .cloned()
            .collect();
        if vals.is_empty() {
            return match &self.kind {
                DuckAggKind::QuantileDisc(_) => ScalarValue::try_from(&self.item_type),
                DuckAggKind::ApproxTopK(_) => ScalarValue::try_from(&DataType::List(Arc::new(
                    Field::new("item", self.item_type.clone(), true),
                ))),
            };
        }
        vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        match &self.kind {
            DuckAggKind::QuantileDisc(frac) => {
                // DuckDB 口径（语料五点实锚锁定）：idx = floor(frac * (N-1))
                // ——0.5/万行 → 4999 ✓ 0.1→999 ✓ 0.0→0 ✓ 1.0→9999 ✓
                let n = vals.len();
                let idx = ((frac * (n as f64 - 1.0)).floor().max(0.0) as usize).min(n - 1);
                Ok(vals[idx].clone())
            }
            DuckAggKind::ApproxTopK(k) => {
                // 频次降序 top-k；平票按值降序（语料 log 分布无平票，
                // 平票口径为保守推断；k 大于值域时全量按序返回）
                let mut runs: Vec<(usize, ScalarValue)> = Vec::new(); // (len, value)
                let mut i = 0usize;
                while i < vals.len() {
                    let mut j = i + 1;
                    while j < vals.len() && vals[j] == vals[i] {
                        j += 1;
                    }
                    runs.push((j - i, vals[i].clone()));
                    i = j;
                }
                runs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| {
                    b.1.partial_cmp(&a.1)
                        .unwrap_or(std::cmp::Ordering::Equal)
                }));
                let top: Vec<ScalarValue> = runs.into_iter().take(*k).map(|(_, v)| v).collect();
                Ok(ScalarValue::List(ScalarValue::new_list(
                    &top,
                    &self.item_type,
                    true,
                )))
            }
        }
    }

    fn state(&mut self) -> Result<Vec<ScalarValue>> {
        Ok(vec![ScalarValue::List(ScalarValue::new_list(
            &self.values,
            &self.item_type,
            true,
        ))])
    }

    fn merge_batch(&mut self, states: &[ArrayRef]) -> Result<()> {
        use datafusion::arrow::array::AsArray;
        let Some(lists) = states.first() else {
            return Ok(());
        };
        let Some(list_arr) = lists.as_list_opt::<i32>() else {
            return Ok(());
        };
        for i in 0..list_arr.len() {
            if list_arr.is_null(i) {
                continue;
            }
            let inner = list_arr.value(i);
            for j in 0..inner.len() {
                self.values.push(ScalarValue::try_from_array(&inner, j)?);
            }
        }
        Ok(())
    }

    fn size(&self) -> usize {
        self.values.capacity() * std::mem::size_of::<ScalarValue>()
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// quantile_disc(x, frac)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Hash, Eq, PartialEq)]
struct QuantileDiscUdaf {
    signature: Signature,
}

impl QuantileDiscUdaf {
    fn new() -> Self {
        Self {
            signature: Signature::variadic_any(Volatility::Immutable),
        }
    }
}

impl AggregateUDFImpl for QuantileDiscUdaf {
    fn name(&self) -> &str {
        "quantile_disc"
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, arg_types: &[DataType]) -> Result<DataType> {
        arg_types.first().cloned().ok_or_else(|| {
            datafusion::error::DataFusionError::Plan("quantile_disc requires an argument".into())
        })
    }
    fn state_fields(&self, args: StateFieldsArgs) -> Result<Vec<FieldRef>> {
        let out = args.return_field.as_ref().clone();
        let item = Field::new("item", out.data_type().clone(), true);
        Ok(vec![Arc::new(Field::new(
            "values",
            DataType::List(Arc::new(item)),
            true,
        ))])
    }
    fn accumulator(&self, acc_args: AccumulatorArgs) -> Result<Box<dyn Accumulator>> {
        let frac = literal_second_arg_f64(&acc_args, 0.5);
        Ok(Box::new(DuckAggAcc {
            values: Vec::new(),
            kind: DuckAggKind::QuantileDisc(frac),
            item_type: acc_args.return_field.data_type().clone(),
        }))
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// approx_top_k(x, k)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Hash, Eq, PartialEq)]
struct ApproxTopKUdaf {
    signature: Signature,
}

impl ApproxTopKUdaf {
    fn new() -> Self {
        Self {
            signature: Signature::variadic_any(Volatility::Immutable),
        }
    }
}

impl AggregateUDFImpl for ApproxTopKUdaf {
    fn name(&self) -> &str {
        "approx_top_k"
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, arg_types: &[DataType]) -> Result<DataType> {
        let item = arg_types
            .first()
            .cloned()
            .ok_or_else(|| {
                datafusion::error::DataFusionError::Plan("approx_top_k requires an argument".into())
            })?;
        Ok(DataType::List(Arc::new(Field::new("item", item, true))))
    }
    fn state_fields(&self, args: StateFieldsArgs) -> Result<Vec<FieldRef>> {
        // 状态元素类型 = 输入列类型（return 是 List(item)，取内层）
        let inner = match args.return_field.data_type() {
            DataType::List(f) => f.data_type().clone(),
            other => other.clone(),
        };
        let item = Field::new("item", inner, true);
        Ok(vec![Arc::new(Field::new(
            "values",
            DataType::List(Arc::new(item)),
            true,
        ))])
    }
    fn accumulator(&self, acc_args: AccumulatorArgs) -> Result<Box<dyn Accumulator>> {
        let k = literal_second_arg_usize(&acc_args, usize::MAX) ;
        Ok(Box::new(DuckAggAcc {
            values: Vec::new(),
            kind: DuckAggKind::ApproxTopK(k),
            item_type: match acc_args.return_field.data_type() {
                DataType::List(f) => f.data_type().clone(),
                other => other.clone(),
            },
        }))
    }
}

/// 第二参字面量提取（f64）——ordered_set_udaf::literal_fraction 同款物理表达式法。
fn literal_second_arg_f64(args: &AccumulatorArgs, default: f64) -> f64 {
    use datafusion::physical_expr::PhysicalExpr;
    let Some(expr) = args.exprs.get(1) else {
        return default;
    };
    let batch = datafusion::arrow::record_batch::RecordBatch::new_empty(Arc::new(
        args.schema.as_ref().clone(),
    ));
    let Ok(cv) = expr.evaluate(&batch) else {
        return default;
    };
    if let datafusion::logical_expr::ColumnarValue::Scalar(sc) = cv
        && let Ok(ScalarValue::Float64(Some(f))) = sc.cast_to(&DataType::Float64)
    {
        return f;
    }
    default
}

/// 第二参字面量提取（usize）。
fn literal_second_arg_usize(args: &AccumulatorArgs, default: usize) -> usize {
    let f = literal_second_arg_f64(args, default as f64);
    if f >= 0.0 && f.is_finite() {
        f as usize
    } else {
        default
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 导出与注册
// ─────────────────────────────────────────────────────────────────────────────

pub fn register_duckdb_aggs(ctx: &datafusion::prelude::SessionContext) {
    ctx.register_udaf(AggregateUDF::from(QuantileDiscUdaf::new()));
    ctx.register_udaf(AggregateUDF::from(ApproxTopKUdaf::new()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantile_disc_floor_semantics() {
        // DuckDB 口径（语料五点实锚）：idx = floor(frac * (N-1))
        let vals: Vec<ScalarValue> = (0..10000).map(|i| ScalarValue::Int64(Some(i))).collect();
        let mut acc = DuckAggAcc {
            values: vals,
            kind: DuckAggKind::QuantileDisc(0.5),
            item_type: DataType::Int64,
        };
        assert_eq!(acc.evaluate().unwrap(), ScalarValue::Int64(Some(4999)));
        let mk = |frac| DuckAggAcc {
            values: (0..10000).map(|i| ScalarValue::Int64(Some(i))).collect(),
            kind: DuckAggKind::QuantileDisc(frac),
            item_type: DataType::Int64,
        };
        assert_eq!(mk(0.0).evaluate().unwrap(), ScalarValue::Int64(Some(0)));
        assert_eq!(mk(1.0).evaluate().unwrap(), ScalarValue::Int64(Some(9999)));
        assert_eq!(mk(0.1).evaluate().unwrap(), ScalarValue::Int64(Some(999)));
        assert_eq!(mk(0.9).evaluate().unwrap(), ScalarValue::Int64(Some(8999)));
    }

    #[test]
    fn approx_top_k_frequency_order() {
        use datafusion::arrow::array::AsArray;
        // 语料真分布复刻：log10(1+i²) round，i∈0..10⁴ → 频次 8:4376 > 7:3845
        // > 6:1216 > 5:385 > 4:121 → top5 = [8,7,6,5,4]（期望实锚）
        let mut vals = Vec::new();
        for i in 0..10000i64 {
            let v = ( (i as f64 * i as f64 + 1.0).log10() ).round() as i64;
            vals.push(ScalarValue::Int64(Some(v)));
        }
        vals.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mut acc = DuckAggAcc {
            values: vals,
            kind: DuckAggKind::ApproxTopK(5),
            item_type: DataType::Int64,
        };
        let out = acc.evaluate().unwrap();
        let ScalarValue::List(arr) = out else {
            panic!("expect list");
        };
        let inner = arr.value(0);
        let got: Vec<i64> = (0..inner.len())
            .map(|i| {
                inner
                    .as_any()
                    .downcast_ref::<datafusion::arrow::array::Int64Array>()
                    .unwrap()
                    .value(i)
            })
            .collect();
        assert_eq!(got, vec![8, 7, 6, 5, 4]);
    }
}
