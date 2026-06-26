//! 字段脱敏 mask_value 集成测试（铁律 16：public API 测试必须在 tests/）
//!
//! 原测试位于 src/executor/field_security.rs 内嵌 #[cfg(test)]，
//! 因 mask_value 是 pub fn 且测试使用 test_ 前缀，违反铁律 16 和 17。
//! 此处通过 public API mask_value 间接验证私有函数 mask_str 的行为。

use pks_db::executor::field_security::mask_value;
use serde_json::Value;

/// 手机号脱敏：11 位数字 → 138****5678
#[test]
fn mask_phone_produces_middle_asterisks() {
    let result = mask_value(&Value::from("13812345678"));
    assert_eq!(result, Value::from("138****5678"));
}

/// 身份证脱敏：18 位 → 110101****1234
#[test]
fn mask_id_card_preserves_prefix_and_suffix() {
    let result = mask_value(&Value::from("110101199001011234"));
    assert_eq!(result, Value::from("110101****1234"));
}

/// 邮箱脱敏：含 @ → z****@example.com
#[test]
fn mask_email_hides_local_part() {
    let result = mask_value(&Value::from("zhangsan@example.com"));
    assert_eq!(result, Value::from("z****@example.com"));
}

/// 长度 ≤ 2 的字符串全部替换为 ****
#[test]
fn mask_short_string_returns_full_asterisks() {
    assert_eq!(mask_value(&Value::from("ab")), Value::from("****"));
    assert_eq!(mask_value(&Value::from("a")), Value::from("****"));
}

/// 通用字符串：保留首尾各 1 字符，中间 ****
#[test]
fn mask_generic_string_keeps_first_and_last() {
    assert_eq!(mask_value(&Value::from("hello")), Value::from("h****o"));
}

/// 非字符串类型不做掩码，原值返回
#[test]
fn mask_non_string_value_passes_through() {
    assert_eq!(mask_value(&Value::from(42)), Value::from(42));
}
