use super::*;

pub fn apply_atomic_op(current: &ColumnValue, op: &Value) -> PksResult<ColumnValue> {
    use pks_common::backend_utils::apply_update_operation_to_value;

    // 算子对象形态：解析后委托权威实现（含校验）
    if op.is_object()
        && let Some(parsed) = pks_common::protocol_types::parse_update_operation(op)
    {
        let mut cv = super::type_convert::column_value_to_compact(current);
        apply_update_operation_to_value(&mut cv, &parsed)?;
        return Ok(super::type_convert::json_to_column_value(
            &cv.to_json_value(),
        ));
    }

    // 裸数值：旧语义（数值字段加法），类型不匹配降级为字面值写入
    match (current, op) {
        (ColumnValue::I64(cur), Value::Number(n)) => {
            if let Some(delta) = n.as_i64() {
                Ok(ColumnValue::I64(cur + delta))
            } else {
                Ok(json_to_column_value(op))
            }
        }
        (ColumnValue::F64(cur), Value::Number(n)) => {
            if let Some(delta) = n.as_f64() {
                Ok(ColumnValue::F64(cur + delta))
            } else {
                Ok(json_to_column_value(op))
            }
        }
        _ => Ok(json_to_column_value(op)),
    }
}

/// 非 x86_64 标量回退
#[cfg(not(target_arch = "x86_64"))]
fn simd_filter_i64_slice(slice: &[i64], target: i64, cmp: SimdCmp) -> Vec<usize> {
    slice
        .iter()
        .enumerate()
        .filter(|(_, v)| simd_cmp_i64(**v, target, cmp))
        .map(|(i, _)| i)
        .collect()
}
