//! PG ordered-set 聚合补齐：`percentile_disc` 与 `mode`（OLAP 追评 gap1）。
//!
//! 背景：DF 55 内置 `percentile_cont`（含 WITHIN GROUP 语法）但缺
//! `percentile_disc` / `mode`——PG 分析迁移最常用三件套缺两个。
//!
//! 语义（对齐 PG 文档）：
//! - `percentile_disc(fraction) WITHIN GROUP (ORDER BY x)`：取排序后第
//!   `ceil(fraction * N)` 位的**输入原值**（离散值；cont 是线性插值）。
//! - `mode() WITHIN GROUP (ORDER BY x)`：出现频次最高的值；平票取排序
//!   最前（PG 确定语义）。
//!
//! 实现策略：Accumulator 攒 Vec<ScalarValue>，evaluate 时排序求值（内存口径
//! 与 array_agg 同级：全量驻留；state=List，merge 全量合并语义正确）。

use std::fmt::Debug;
use std::sync::Arc;

use datafusion::arrow::array::{Array, ArrayRef, AsArray};
use datafusion::arrow::datatypes::{DataType, Field, FieldRef};
use datafusion::common::{Result, ScalarValue};
use datafusion::logical_expr::function::{AccumulatorArgs, StateFieldsArgs};
use datafusion::logical_expr::{
    Accumulator, AggregateUDF, AggregateUDFImpl, Signature, Volatility,
};

// ─────────────────────────────────────────────────────────────────────────────
// 公共：有序集合累积器
// ─────────────────────────────────────────────────────────────────────────────

/// 有序集合聚合状态：全量收集，evaluate 时排序求值。
#[derive(Debug)]
struct OrderedSetAcc {
    values: Vec<ScalarValue>,
    /// percentile_disc 的分位参数（mode 忽略）
    fraction: Option<f64>,
    /// mode 用：true=求众数；false=求分位原值
    is_mode: bool,
    out_type: DataType,
}

impl Accumulator for OrderedSetAcc {
    fn update_batch(&mut self, values: &[ArrayRef]) -> Result<()> {
        // SqlToRel（datafusion-sql function.rs WITHIN GROUP 分支）把排序列
        // **prepend 到首参**：args = (sort_col, fraction...)。聚合数据取首参；
        // 末参是分位字面量列（常量），喂给 accumulator 时由 literal_fraction
        // 在构造期提取，update 路径忽略。
        let Some(arr) = values.first() else {
            return Ok(());
        };
        for i in 0..arr.len() {
            self.values.push(ScalarValue::try_from_array(arr, i)?);
        }
        Ok(())
    }

    fn evaluate(&mut self) -> Result<ScalarValue> {
        // 剔除 null（PG ordered-set 聚合忽略 null 输入）
        let mut vals: Vec<ScalarValue> = self
            .values
            .iter()
            .filter(|v| !v.is_null())
            .cloned()
            .collect();
        if vals.is_empty() {
            return ScalarValue::try_from(&self.out_type);
        }
        vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        if self.is_mode {
            // 众数：最大连续段；平票取最前（排序后即最小值——PG 确定语义）
            let mut best_idx = 0usize;
            let mut best_len = 1usize;
            let mut i = 0usize;
            while i < vals.len() {
                let mut j = i + 1;
                while j < vals.len() && vals[j] == vals[i] {
                    j += 1;
                }
                if j - i > best_len {
                    best_len = j - i;
                    best_idx = i;
                }
                i = j;
            }
            return Ok(vals[best_idx].clone());
        }
        // percentile_disc：第 ceil(fraction*N) 位（1-based，PG 语义），钳 [1,N]
        let f = self.fraction.unwrap_or(0.5).clamp(0.0, 1.0);
        let n = vals.len();
        let row = ((f * n as f64).ceil() as usize).clamp(1, n);
        Ok(vals[row - 1].clone())
    }

    fn size(&self) -> usize {
        std::mem::size_of_val(self)
            + self.values.capacity() * std::mem::size_of::<ScalarValue>()
    }

    fn state(&mut self) -> Result<Vec<ScalarValue>> {
        let values: Vec<ScalarValue> = self.values.clone();
        let arr = ScalarValue::new_list(&values, &self.out_type, true);
        Ok(vec![ScalarValue::List(arr)])
    }

    fn merge_batch(&mut self, states: &[ArrayRef]) -> Result<()> {
        let Some(arr) = states.first() else {
            return Ok(());
        };
        let list_arr = arr.as_list::<i32>();
        for i in 0..list_arr.len() {
            if list_arr.is_null(i) {
                continue;
            }
            let vals = list_arr.value(i);
            for j in 0..vals.len() {
                self.values.push(ScalarValue::try_from_array(vals.as_ref(), j)?);
            }
        }
        Ok(())
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// percentile_disc(fraction) WITHIN GROUP (ORDER BY x)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Hash, Eq, PartialEq)]
struct PercentileDiscUdaf {
    signature: Signature,
}

impl PercentileDiscUdaf {
    fn new() -> Self {
        Self {
            signature: Signature::variadic_any(Volatility::Immutable),
        }
    }
}

impl AggregateUDFImpl for PercentileDiscUdaf {
    fn name(&self) -> &str {
        "percentile_disc"
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn supports_within_group_clause(&self) -> bool {
        true
    }
    fn return_type(&self, arg_types: &[DataType]) -> Result<DataType> {
        // WITHIN GROUP 注入排序列为末参；返回该列原类型
        arg_types.first().cloned().ok_or_else(|| {
            datafusion::error::DataFusionError::Plan("percentile_disc requires an argument".into())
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
        // 分位参数：WITHIN GROUP 首参（字面量）；提不出回落 0.5（PG 语义中位）
        let fraction = literal_fraction(&acc_args);
        Ok(Box::new(OrderedSetAcc {
            values: Vec::new(),
            fraction: Some(fraction),
            is_mode: false,
            out_type: acc_args.return_field.data_type().clone(),
        }))
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// mode() WITHIN GROUP (ORDER BY x)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Hash, Eq, PartialEq)]
struct ModeUdaf {
    signature: Signature,
}

impl ModeUdaf {
    fn new() -> Self {
        Self {
            signature: Signature::variadic_any(Volatility::Immutable),
        }
    }
}

impl AggregateUDFImpl for ModeUdaf {
    fn name(&self) -> &str {
        "mode"
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn supports_within_group_clause(&self) -> bool {
        true
    }
    fn return_type(&self, arg_types: &[DataType]) -> Result<DataType> {
        arg_types.first().cloned().ok_or_else(|| {
            datafusion::error::DataFusionError::Plan("mode requires an argument".into())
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
        Ok(Box::new(OrderedSetAcc {
            values: Vec::new(),
            fraction: None,
            is_mode: true,
            out_type: acc_args.return_field.data_type().clone(),
        }))
    }
}

/// 从 AccumulatorArgs 提取分位字面量（WITHIN GROUP 首参注入形态，物理 Literal）。
fn literal_fraction(args: &AccumulatorArgs) -> f64 {
    // 通用法：对空批 evaluate 物理表达式——Literal 恒返回自身值，零 downcast。
    use datafusion::physical_expr::PhysicalExpr;
    let Some(expr) = args.exprs.last() else {
        return 0.5;
    };
    let batch = datafusion::arrow::record_batch::RecordBatch::new_empty(Arc::new(
        args.schema.as_ref().clone(),
    ));
    let Ok(cv) = expr.evaluate(&batch) else {
        return 0.5;
    };
    let sc = match cv {
        datafusion::logical_expr::ColumnarValue::Scalar(sc) => sc,
        _ => return 0.5,
    };
    if let Ok(ScalarValue::Float64(Some(f))) = sc.cast_to(&DataType::Float64) {
        return f;
    }
    0.5
}

// ─────────────────────────────────────────────────────────────────────────────
// 导出与注册
// ─────────────────────────────────────────────────────────────────────────────

pub fn create_percentile_disc_udaf() -> AggregateUDF {
    AggregateUDF::from(PercentileDiscUdaf::new())
}

pub fn create_mode_udaf() -> AggregateUDF {
    AggregateUDF::from(ModeUdaf::new())
}

/// 注册入口（PksSessionContext::register_custom_functions 调用）。
pub fn register_ordered_set_aggs(ctx: &datafusion::prelude::SessionContext) {
    use datafusion::execution::FunctionRegistry;
    let _ = ctx.register_udaf(create_percentile_disc_udaf());
    let _ = ctx.register_udaf(create_mode_udaf());
}
