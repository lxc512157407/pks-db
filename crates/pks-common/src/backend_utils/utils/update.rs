/// 更新操作和快照键解析
use crate::error::{PksError, PksResult};
use crate::protocol_types::UpdateOperation;
use crate::value::CompactValue;

/// 应用更新操作（公共函数，供 bitcask_backend 复用）
pub fn apply_update_operation_to_value(
    value: &mut CompactValue,
    op: &UpdateOperation,
) -> PksResult<()> {
    let new_value = match op {
        UpdateOperation::Set(v) => CompactValue::from_json_value(v.clone()),
        UpdateOperation::Unset => CompactValue::Null,
        UpdateOperation::Add(v) => numeric_update(value, |f| Ok(f + v))?,
        UpdateOperation::Sub(v) => numeric_update(value, |f| checked_non_negative(f - v))?,
        UpdateOperation::Mul(v) => numeric_update(value, |f| Ok(f * v))?,
        UpdateOperation::Div(v) => {
            if *v == 0.0 {
                return Err(PksError::ValidationError("divisor must not be zero".into()));
            }
            numeric_update(value, |f| Ok(f / v))?
        }
        UpdateOperation::Inc => numeric_update(value, |f| Ok(f + 1.0))?,
        UpdateOperation::Dec => numeric_update(value, |f| checked_non_negative(f - 1.0))?,
    };

    *value = new_value;
    Ok(())
}

fn numeric_update<F>(value: &CompactValue, f: F) -> PksResult<CompactValue>
where
    F: FnOnce(f64) -> PksResult<f64>,
{
    let Some(number) = value.as_f64() else {
        return Err(PksError::ValidationError("unsupported atomic operation type".into()));
    };

    let result = f(number)?;

    // Bug修复：类型保持。原先无条件返回 F64，导致 I64/U64 字段经 $inc 后类型被污染
    // （如 5 → 6.0），破坏类型一致性，且让 as_i64() 提取失败。
    // 修复后：若原始值是整数类型且结果仍是精确整数值，保持原整数类型。
    match value {
        CompactValue::I64(_) => {
            if result.is_finite()
                && result.fract() == 0.0
                && let Some(i) = float_to_i64_saturating(result)
            {
                return Ok(CompactValue::I64(i));
            }
            Ok(CompactValue::F64(result))
        }
        CompactValue::U64(_) => {
            if result.is_finite()
                && result.fract() == 0.0
                && result >= 0.0
                && let Some(u) = float_to_u64_saturating(result)
            {
                return Ok(CompactValue::U64(u));
            }
            Ok(CompactValue::F64(result))
        }
        _ => Ok(CompactValue::F64(result)),
    }
}

/// 将 f64 安全转为 i64：超出范围返回 None（调用方 fallback 到 F64）。
fn float_to_i64_saturating(f: f64) -> Option<i64> {
    // Code review I2 修复：i64::MAX as f64 因 f64 精度舍入为 2^63（>i64::MAX），
    // 边界值必须用 >= 才能正确拒绝，否则 i64::MAX+1 会静默饱和为 i64::MAX（自增失败）。
    if f >= (i64::MAX as f64) || f < (i64::MIN as f64) {
        None
    } else {
        Some(f as i64)
    }
}

/// 将 f64 安全转为 u64：超出范围返回 None。
fn float_to_u64_saturating(f: f64) -> Option<u64> {
    // 同 I2：u64::MAX as f64 舍入为 2^64，需 >= 才能正确拒绝边界值。
    if f >= (u64::MAX as f64) || f < 0.0 {
        None
    } else {
        Some(f as u64)
    }
}

fn checked_non_negative(value: f64) -> PksResult<f64> {
    if value < 0.0 {
        Err(PksError::ValidationError("numeric operation result must not be negative".into()))
    } else {
        Ok(value)
    }
}

/// 解析快照键
pub fn parse_snapshot_key(key: &str) -> (&str, i64) {
    let parts: Vec<&str> = key.split(':').collect();
    if parts.len() >= 2
        && let Some(key_part) = parts.get(1)
        && let Ok(k) = key_part.parse::<i64>()
    {
        return (*parts.first().unwrap_or(&""), k);
    }
    ("", 0)
}
