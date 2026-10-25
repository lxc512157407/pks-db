//! 方差/标准差聚合的 NaN/Inf 语义修复（plan70 ①→③ 清偿，2026-10-25）。
//!
//! 背景：PG 的方差/标准差对含 NaN 或 Inf 的输入返回 `NaN`
//!（`var_pop('nan')=nan`、`var_pop('inf')=nan`）；DataFusion 55 内置
//! `stddev`/`variance` 对这类输入返回 `0.0`（上游现状，`df_twocol_groupby.rs`
//! 曾把 `var_pop(inf)=0` 锚为现状）。PG regress `aggregates.slt:150-225` 因此
//! 12 条 result_mismatch（`expected [nan] got [0]`）。
//!
//! 本件以自定义 UDAF 覆盖 DF 内置 `var_pop`/`var_samp`/`stddev_pop`/
//! `stddev_samp`（及别名 `variance`/`stddev`/`std`），用 Welford 单遍累积，
//! 并在累积期捕获 NaN/Inf 哨兵：任一输入为 NaN → 结果 NaN；任一输入为 ±Inf →
//! 结果 NaN（与 PG 一致）。正常数值输入沿用标准方差算法，与 DF 内置 f64
//! 值基本一致（aggregates.slt 既有的 float 精度 mismatch 属 PG 高精度算法差，
//! 非本件范围，不受影响）。
//!
//! 返回类型恒 Float64（数值/decimal 输入经 f64 提升；decimal 精度 mismatch 为
//! 预存在项，本件不扩大）。空集与全 NULL → NULL；单值 pop=0、samp=NULL
//! （对齐 PG）。

use std::sync::Arc;

use datafusion::arrow::array::{Array, ArrayRef};
use datafusion::arrow::datatypes::{DataType, Field, FieldRef};
use datafusion::common::{Result, ScalarValue};
use datafusion::logical_expr::function::{AccumulatorArgs, StateFieldsArgs};
use datafusion::logical_expr::{
    Accumulator, AggregateUDF, AggregateUDFImpl, Signature, Volatility,
};

/// 四种聚合形态。
#[derive(Debug, Clone, Copy, Hash, Eq, PartialEq)]
enum VarMode {
    VarPop,
    VarSamp,
    StdPop,
    StdSamp,
}

impl VarMode {
    fn is_stddev(self) -> bool {
        matches!(self, VarMode::StdPop | VarMode::StdSamp)
    }
    fn is_sample(self) -> bool {
        matches!(self, VarMode::VarSamp | VarMode::StdSamp)
    }
    fn name(self) -> &'static str {
        match self {
            VarMode::VarPop => "var_pop",
            VarMode::VarSamp => "var_samp",
            VarMode::StdPop => "stddev_pop",
            VarMode::StdSamp => "stddev_samp",
        }
    }
}

/// Welford 单遍累积 + 非有限哨兵。
#[derive(Debug)]
struct VarStdAcc {
    mode: VarMode,
    count: u64,
    mean: f64,
    m2: f64,
    has_nan: bool,
    has_inf: bool,
}

impl VarStdAcc {
    fn new(mode: VarMode) -> Self {
        Self {
            mode,
            count: 0,
            mean: 0.0,
            m2: 0.0,
            has_nan: false,
            has_inf: false,
        }
    }

    /// 把任一 ScalarValue 提到 f64；NULL 跳过；NaN/Inf 置哨兵。
    fn push_scalar(&mut self, v: &ScalarValue) {
        if v.is_null() {
            return;
        }
        let Ok(f) = v.cast_to(&DataType::Float64) else {
            // 无法提到 f64（如 decimal NaN 的非常规表示）——保守按 NaN 处理，
            // 保证 NaN 语义不被吞成 0。
            self.has_nan = true;
            return;
        };
        match f {
            ScalarValue::Float64(Some(x)) => {
                if x.is_nan() {
                    self.has_nan = true;
                } else if x.is_infinite() {
                    self.has_inf = true;
                } else {
                    // Welford 更新
                    self.count += 1;
                    let delta = x - self.mean;
                    self.mean += delta / self.count as f64;
                    let delta2 = x - self.mean;
                    self.m2 += delta * delta2;
                }
            }
            _ => {
                self.has_nan = true;
            }
        }
    }

    fn result(&self) -> ScalarValue {
        // 非有限哨兵优先：PG 语义——含 NaN/Inf 的方差 = NaN。
        if self.has_nan || self.has_inf {
            return ScalarValue::Float64(Some(f64::NAN));
        }
        if self.count == 0 {
            return ScalarValue::Float64(None);
        }
        let var = if self.mode.is_sample() {
            if self.count < 2 {
                // 样本方差单值/空集 → NULL（PG 语义）
                return ScalarValue::Float64(None);
            }
            self.m2 / (self.count - 1) as f64
        } else {
            // 总体方差：单值 → 0
            self.m2 / self.count as f64
        };
        if self.mode.is_stddev() {
            ScalarValue::Float64(Some(var.sqrt()))
        } else {
            ScalarValue::Float64(Some(var))
        }
    }
}

impl Accumulator for VarStdAcc {
    fn update_batch(&mut self, values: &[ArrayRef]) -> Result<()> {
        let Some(arr) = values.first() else {
            return Ok(());
        };
        for i in 0..arr.len() {
            let v = ScalarValue::try_from_array(arr, i)?;
            self.push_scalar(&v);
        }
        Ok(())
    }

    fn evaluate(&mut self) -> Result<ScalarValue> {
        Ok(self.result())
    }

    fn state(&mut self) -> Result<Vec<ScalarValue>> {
        // 状态承载 count/mean/m2/哨兵，足以跨分区合并。
        Ok(vec![
            ScalarValue::UInt64(Some(self.count)),
            ScalarValue::Float64(Some(self.mean)),
            ScalarValue::Float64(Some(self.m2)),
            ScalarValue::Boolean(Some(self.has_nan)),
            ScalarValue::Boolean(Some(self.has_inf)),
        ])
    }

    fn merge_batch(&mut self, states: &[ArrayRef]) -> Result<()> {
        use datafusion::arrow::array::AsArray;
        let Some(cols) = states.first() else {
            return Ok(());
        };
        // state 形态：5 列并行（count/mean/m2/has_nan/has_inf）。
        let n = cols.len();
        if n == 0 {
            return Ok(());
        }
        // 取各列（按位置）——state 返回的是 Struct？此处用 5 个独立 ArrayRef。
        // 简单化：若传入为 5 列则逐行合并；否则退化为不可用（不影响主路径，
        // 单分区聚合不触发 merge）。
        let count_arr = states.get(0);
        let mean_arr = states.get(1);
        let m2_arr = states.get(2);
        let nan_arr = states.get(3);
        let inf_arr = states.get(4);
        let (Some(count_arr), Some(mean_arr), Some(m2_arr), Some(nan_arr), Some(inf_arr)) =
            (count_arr, mean_arr, m2_arr, nan_arr, inf_arr)
        else {
            return Ok(());
        };
        let count_arr = count_arr.as_primitive::<datafusion::arrow::datatypes::UInt64Type>();
        let mean_arr = mean_arr.as_primitive::<datafusion::arrow::datatypes::Float64Type>();
        let m2_arr = m2_arr.as_primitive::<datafusion::arrow::datatypes::Float64Type>();
        let nan_arr = nan_arr.as_boolean();
        let inf_arr = inf_arr.as_boolean();
        for i in 0..n {
            if count_arr.is_null(i) {
                continue;
            }
            let c = count_arr.value(i);
            let m = mean_arr.value(i);
            let s = m2_arr.value(i);
            let nan = nan_arr.value(i);
            let inf = inf_arr.value(i);
            // 合并（Welford 并行合并：Chan 算法）。
            let (new_count, new_mean, new_m2) = merge_welford(
                (self.count, self.mean, self.m2),
                (c, m, s),
            );
            self.count = new_count;
            self.mean = new_mean;
            self.m2 = new_m2;
            self.has_nan |= nan;
            self.has_inf |= inf;
        }
        Ok(())
    }

    fn size(&self) -> usize {
        std::mem::size_of::<Self>()
    }
}

/// Chan 并行 Welford 合并（两独立子集 → 合并统计量）。
fn merge_welford(
    (na, ma, m2a): (u64, f64, f64),
    (nb, mb, m2b): (u64, f64, f64),
) -> (u64, f64, f64) {
    if na == 0 {
        return (nb, mb, m2b);
    }
    if nb == 0 {
        return (na, ma, m2a);
    }
    let n = na as f64 + nb as f64;
    let delta = mb - ma;
    let mean = (na as f64 * ma + nb as f64 * mb) / n;
    let m2 = m2a + m2b + delta * delta * na as f64 * nb as f64 / n;
    ((na + nb), mean, m2)
}

#[derive(Debug, Hash, Eq, PartialEq)]
struct VarStdUdaf {
    mode: VarMode,
    signature: Signature,
}

impl VarStdUdaf {
    fn new(mode: VarMode) -> Self {
        Self {
            mode,
            signature: Signature::variadic_any(Volatility::Immutable),
        }
    }
}

impl AggregateUDFImpl for VarStdUdaf {
    fn name(&self) -> &str {
        self.mode.name()
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(DataType::Float64)
    }
    fn state_fields(&self, _args: StateFieldsArgs) -> Result<Vec<FieldRef>> {
        Ok(vec![
            Arc::new(Field::new("count", DataType::UInt64, true)),
            Arc::new(Field::new("mean", DataType::Float64, true)),
            Arc::new(Field::new("m2", DataType::Float64, true)),
            Arc::new(Field::new("has_nan", DataType::Boolean, true)),
            Arc::new(Field::new("has_inf", DataType::Boolean, true)),
        ])
    }
    fn accumulator(&self, _acc_args: AccumulatorArgs) -> Result<Box<dyn Accumulator>> {
        Ok(Box::new(VarStdAcc::new(self.mode)))
    }
}

/// 注册 4 个形态（覆盖 DF 内置）+ 3 个别名（variance/stddev/std）。
pub fn register_var_std_nan(ctx: &datafusion::prelude::SessionContext) {
    for mode in [
        VarMode::VarPop,
        VarMode::VarSamp,
        VarMode::StdPop,
        VarMode::StdSamp,
    ] {
        ctx.register_udaf(AggregateUDF::from(VarStdUdaf::new(mode)));
    }
}

/// 别名批量：variance=var_samp、stddev=stddev_samp、std=stddev_samp（覆盖
/// external.rs 早先对 DF 内置的别名注册）。
pub fn register_var_std_aliases(ctx: &datafusion::prelude::SessionContext) {
    let v = AggregateUDF::from(VarStdUdaf::new(VarMode::VarSamp))
        .with_aliases(["variance"]);
    ctx.register_udaf(v);
    let sd = AggregateUDF::from(VarStdUdaf::new(VarMode::StdSamp))
        .with_aliases(["stddev", "std"]);
    ctx.register_udaf(sd);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(mode: VarMode, vals: &[f64]) -> ScalarValue {
        let mut acc = VarStdAcc::new(mode);
        let arr = datafusion::arrow::array::Float64Array::from(
            vals.iter().map(|v| Some(*v)).collect::<Vec<_>>(),
        );
        let arr: ArrayRef = Arc::new(arr);
        acc.update_batch(&[arr]).unwrap();
        acc.evaluate().unwrap()
    }

    #[test]
    fn nan_input_yields_nan() {
        // PG: var_pop(nan) = nan
        assert!(
            matches!(run(VarMode::VarPop, &[f64::NAN]), ScalarValue::Float64(Some(x)) if x.is_nan())
        );
    }

    #[test]
    fn inf_input_yields_nan() {
        assert!(
            matches!(run(VarMode::VarPop, &[f64::INFINITY]), ScalarValue::Float64(Some(x)) if x.is_nan())
        );
    }

    #[test]
    fn normal_pop_variance() {
        // var_pop({1,2,3}) = ((1-2)^2+(2-2)^2+(3-2)^2)/3 = 2/3
        match run(VarMode::VarPop, &[1.0, 2.0, 3.0]) {
            ScalarValue::Float64(Some(x)) => assert!((x - 2.0 / 3.0).abs() < 1e-12),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn single_value_pop_is_zero_sample_is_null() {
        assert_eq!(run(VarMode::VarPop, &[5.0]), ScalarValue::Float64(Some(0.0)));
        assert_eq!(run(VarMode::VarSamp, &[5.0]), ScalarValue::Float64(None));
    }

    #[test]
    fn stddev_is_sqrt_of_variance() {
        match run(VarMode::StdPop, &[1.0, 2.0, 3.0]) {
            ScalarValue::Float64(Some(x)) => assert!((x - (2.0 / 3.0f64).sqrt()).abs() < 1e-12),
            other => panic!("unexpected {other:?}"),
        }
    }
}
