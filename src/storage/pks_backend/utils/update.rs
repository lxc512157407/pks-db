/// 更新操作和快照键解析
use crate::error::{PksError, PksResult};
use crate::protocol::UpdateOperation;
use crate::storage::pks_backend::types::CompactValue;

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
                return Err(PksError::ValidationError("除数不能为零".into()));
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
        return Err(PksError::ValidationError("不支持的原子操作类型".into()));
    };

    f(number).map(CompactValue::F64)
}

fn checked_non_negative(value: f64) -> PksResult<f64> {
    if value < 0.0 {
        Err(PksError::ValidationError("数值操作结果不能为负数".into()))
    } else {
        Ok(value)
    }
}

/// 解析快照键
pub fn parse_snapshot_key(key: &str) -> (&str, i64) {
    let parts: Vec<&str> = key.split(':').collect();
    if parts.len() >= 2 {
        if let Ok(k) = parts[1].parse::<i64>() {
            return (parts[0], k);
        }
    }
    ("", 0)
}
