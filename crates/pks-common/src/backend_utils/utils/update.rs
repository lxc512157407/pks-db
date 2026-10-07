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
    //
    // F1 连带（wire_compare 2026-10-08）：整数列原子运算产出**非整数**时
    // （如 INT 列 `SET v = v / 5` = 5.4）必须**显式报错**而非静默改写槽位
    // 为 F64——V3 行格式 typeless，反序列化按 entity schema 列类型解码，
    // 运行时类型与列类型错配时 F64 位模式被按 I64 读回（实测 5.4 →
    // 4617765877924338074，全表 scan 脏值）。调用方（translator 算术赋值）
    // 由此把错误面上抛为 SQL 错误，半安全失败优于静默脏数据。
    match value {
        CompactValue::I64(_) => {
            if result.is_finite()
                && result.fract() == 0.0
                && let Some(i) = float_to_i64_saturating(result)
            {
                return Ok(CompactValue::I64(i));
            }
            Err(PksError::ValidationError(
                "atomic arithmetic on integer column produced non-integer result; \
                 cast the column to a float type first"
                    .into(),
            ))
        }
        CompactValue::U64(_) => {
            if result.is_finite()
                && result.fract() == 0.0
                && result >= 0.0
                && let Some(u) = float_to_u64_saturating(result)
            {
                return Ok(CompactValue::U64(u));
            }
            Err(PksError::ValidationError(
                "atomic arithmetic on unsigned integer column produced non-integer result; \
                 cast the column to a float type first"
                    .into(),
            ))
        }
        // 原生 F64/Decimal 列：结果即浮点，类型一致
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // ── Set / Unset ─────────────────────────────────────────────

    #[test]
    fn set_replaces_value_from_json() {
        let mut v = CompactValue::I64(1);
        apply_update_operation_to_value(&mut v, &UpdateOperation::Set(json!("hello"))).unwrap();
        assert_eq!(v.as_str(), Some("hello"));
    }

    #[test]
    fn unset_yields_null() {
        let mut v = CompactValue::I64(1);
        apply_update_operation_to_value(&mut v, &UpdateOperation::Unset).unwrap();
        assert!(v.is_null());
    }

    // ── 数值算子：类型保持契约（I2 修复语义）───────────────────

    #[test]
    fn add_keeps_i64_when_result_is_integer() {
        let mut v = CompactValue::from_json_value(json!(5));
        apply_update_operation_to_value(&mut v, &UpdateOperation::Add(2.0)).unwrap();
        assert_eq!(v, CompactValue::I64(7), "整数+整数必须保持 I64，禁止污染为 F64");
    }

    #[test]
    fn add_on_f64_stays_f64() {
        let mut v = CompactValue::F64(5.5);
        apply_update_operation_to_value(&mut v, &UpdateOperation::Add(1.0)).unwrap();
        assert_eq!(v, CompactValue::F64(6.5));
    }

    #[test]
    fn add_fractional_result_demotes_i64_to_f64() {
        let mut v = CompactValue::I64(5);
        apply_update_operation_to_value(&mut v, &UpdateOperation::Add(0.5)).unwrap();
        assert_eq!(v, CompactValue::F64(5.5), "非精确整数结果降级 F64");
    }

    #[test]
    fn u64_type_preserved_for_non_negative_integer_result() {
        let mut v = CompactValue::U64(10);
        apply_update_operation_to_value(&mut v, &UpdateOperation::Sub(4.0)).unwrap();
        assert_eq!(v, CompactValue::U64(6));
    }

    #[test]
    fn sub_producing_negative_is_rejected() {
        let mut v = CompactValue::I64(3);
        let err = apply_update_operation_to_value(&mut v, &UpdateOperation::Sub(5.0)).unwrap_err();
        assert!(
            err.to_string().contains("must not be negative"),
            "负结果必须拒绝，实际: {err}"
        );
        assert_eq!(v, CompactValue::I64(3), "失败算子不得修改原值");
    }

    #[test]
    fn mul_works_across_types() {
        let mut vi = CompactValue::I64(6);
        apply_update_operation_to_value(&mut vi, &UpdateOperation::Mul(2.0)).unwrap();
        assert_eq!(vi, CompactValue::I64(12));

        let mut vf = CompactValue::F64(1.5);
        apply_update_operation_to_value(&mut vf, &UpdateOperation::Mul(2.0)).unwrap();
        assert_eq!(vf, CompactValue::F64(3.0));
    }

    #[test]
    fn div_by_zero_rejected() {
        let mut v = CompactValue::F64(10.0);
        let err = apply_update_operation_to_value(&mut v, &UpdateOperation::Div(0.0)).unwrap_err();
        assert!(err.to_string().contains("zero"), "除零必须拒绝，实际: {err}");
    }

    #[test]
    fn div_exact_keeps_i64_fractional_demotes() {
        let mut vi = CompactValue::I64(10);
        apply_update_operation_to_value(&mut vi, &UpdateOperation::Div(2.0)).unwrap();
        assert_eq!(vi, CompactValue::I64(5));

        let mut vf = CompactValue::I64(10);
        apply_update_operation_to_value(&mut vf, &UpdateOperation::Div(4.0)).unwrap();
        assert_eq!(vf, CompactValue::F64(2.5));
    }

    #[test]
    fn inc_dec_step_by_one() {
        let mut v = CompactValue::I64(5);
        apply_update_operation_to_value(&mut v, &UpdateOperation::Inc).unwrap();
        assert_eq!(v, CompactValue::I64(6));

        apply_update_operation_to_value(&mut v, &UpdateOperation::Dec).unwrap();
        assert_eq!(v, CompactValue::I64(5));
    }

    #[test]
    fn dec_at_zero_rejected() {
        let mut v = CompactValue::I64(0);
        let err = apply_update_operation_to_value(&mut v, &UpdateOperation::Dec).unwrap_err();
        assert!(err.to_string().contains("must not be negative"));
        assert_eq!(v, CompactValue::I64(0));
    }

    // ── 边界与拒绝面 ────────────────────────────────────────────

    #[test]
    fn i64_overflow_falls_back_to_f64_instead_of_saturating() {
        // I2 修复：i64::MAX+1 不得静默饱和为 i64::MAX，应落 F64
        let mut v = CompactValue::I64(i64::MAX);
        apply_update_operation_to_value(&mut v, &UpdateOperation::Add(1.0)).unwrap();
        assert!(
            matches!(v, CompactValue::F64(_)),
            "越界整数结果必须降级 F64，实际: {v:?}"
        );
    }

    #[test]
    fn u64_overflow_falls_back_to_f64() {
        let mut v = CompactValue::U64(u64::MAX);
        apply_update_operation_to_value(&mut v, &UpdateOperation::Add(1.0)).unwrap();
        assert!(matches!(v, CompactValue::F64(_)));
    }

    #[test]
    fn non_numeric_value_rejected() {
        let mut v = CompactValue::from_json_value(json!("abc"));
        let err =
            apply_update_operation_to_value(&mut v, &UpdateOperation::Add(1.0)).unwrap_err();
        assert!(
            err.to_string().contains("unsupported atomic operation type"),
            "非数值必须拒绝，实际: {err}"
        );
    }

    #[test]
    fn numeric_string_coerced_via_as_f64_semantics() {
        // DSQP §7.1：字符串数字走 as_f64 自动转换；结果为 F64（字符串不保类型）
        let mut v = CompactValue::from_json_value(json!("5"));
        apply_update_operation_to_value(&mut v, &UpdateOperation::Add(1.0)).unwrap();
        assert_eq!(v, CompactValue::F64(6.0));
    }

    #[test]
    fn decimal128_uses_scale_aware_f64() {
        // 250 @ scale 2 = 2.5；+1 = 3.5
        let mut v = CompactValue::Decimal128(250, 2);
        apply_update_operation_to_value(&mut v, &UpdateOperation::Add(1.0)).unwrap();
        assert_eq!(v, CompactValue::F64(3.5));
    }

    // ── parse_snapshot_key ──────────────────────────────────────

    #[test]
    fn snapshot_key_region_key_extra_parts() {
        let (region, k) = parse_snapshot_key("region:42:extra");
        assert_eq!(region, "region");
        assert_eq!(k, 42);
    }

    #[test]
    fn snapshot_key_two_parts() {
        let (region, k) = parse_snapshot_key("t:7");
        assert_eq!(region, "t");
        assert_eq!(k, 7);
    }

    #[test]
    fn snapshot_key_non_numeric_middle_returns_zeroed() {
        let (region, k) = parse_snapshot_key("t:abc");
        assert_eq!(region, "");
        assert_eq!(k, 0);
    }

    #[test]
    fn snapshot_key_no_separator_returns_zeroed() {
        assert_eq!(parse_snapshot_key("onlyone"), ("", 0));
        assert_eq!(parse_snapshot_key(""), ("", 0));
    }

    #[test]
    fn snapshot_key_empty_region_but_numeric_key() {
        let (region, k) = parse_snapshot_key(":42");
        assert_eq!(region, "");
        assert_eq!(k, 42);
    }

    #[test]
    fn snapshot_key_negative_key_supported() {
        let (_, k) = parse_snapshot_key("t:-5");
        assert_eq!(k, -5);
    }
}
