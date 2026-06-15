/// 更新操作和快照键解析
use crate::error::{PksError, PksResult};
use crate::protocol::UpdateOperation;
use crate::storage::pks_backend::types::CompactValue;

/// 应用更新操作（公共函数，供 bitcask_backend 复用）
pub fn apply_update_operation_to_value(
    value: &mut CompactValue,
    op: &UpdateOperation,
) -> PksResult<()> {
    let result = match op {
        UpdateOperation::Set(v) => Some(CompactValue::from_json_value(v.clone())),
        UpdateOperation::Unset => Some(CompactValue::Null),
        UpdateOperation::Add(v) => value.as_f64().map(|f| CompactValue::F64(f + v)),
        UpdateOperation::Sub(v) => value.as_f64().and_then(|f| {
            let new_val = f - v;
            if new_val < 0.0 {
                None
            } else {
                Some(CompactValue::F64(new_val))
            }
        }),
        UpdateOperation::Mul(v) => value.as_f64().map(|f| CompactValue::F64(f * v)),
        UpdateOperation::Div(v) => {
            if *v == 0.0 {
                return Err(PksError::ValidationError("除数不能为零".into()));
            }
            value.as_f64().map(|f| CompactValue::F64(f / v))
        }
        UpdateOperation::Inc => value.as_f64().map(|f| CompactValue::F64(f + 1.0)),
        UpdateOperation::Dec => value.as_f64().and_then(|f| {
            let new_val = f - 1.0;
            if new_val < 0.0 {
                None
            } else {
                Some(CompactValue::F64(new_val))
            }
        }),
    };
    if let Some(new_value) = result {
        *value = new_value;
        Ok(())
    } else {
        Err(PksError::ValidationError("不支持的原子操作类型".into()))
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
