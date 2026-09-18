//! CompactValue PartialEq 跨类型比较单元测试（铁律 16：src/ 内嵌）。
//!
//! 重点验证 A-75（I64↔U64 负数补码假相等）与 BUG-4（I64/U64↔F64 >2^53 精度丢失假相等）
//! 修复的正确性——这两处是数据完整性的正确性关键，既有 types_tests.rs 完全未测跨类型。
//! CompactValue 仅实现 PartialEq（不实现 Eq，因 F64 NaN 不满足自反性）。

use crate::value::{CompactValue, SmallStr};

/// 构造 SmallStr（短字符串）。
fn ss(s: &str) -> SmallStr {
    SmallStr::new(s).unwrap_or_else(|| panic!("SmallStr::new({}) 失败", s))
}

// ===== 同类型相等 =====

#[test]
fn null_equals_null() {
    assert_eq!(CompactValue::Null, CompactValue::Null);
}

#[test]
fn bool_equality() {
    assert_eq!(CompactValue::Bool(true), CompactValue::Bool(true));
    assert_ne!(CompactValue::Bool(true), CompactValue::Bool(false));
}

#[test]
fn i64_same_type_equality() {
    assert_eq!(CompactValue::I64(42), CompactValue::I64(42));
    assert_ne!(CompactValue::I64(42), CompactValue::I64(43));
}

#[allow(clippy::approx_constant)]
#[test]
fn f64_same_type_equality() {
    assert_eq!(CompactValue::F64(3.14), CompactValue::F64(3.14));
}

// ===== SmallStr ↔ String 跨表示（同内容相等）=====

#[test]
fn smallstr_equals_string_same_content() {
    assert_eq!(
        CompactValue::SmallStr(ss("hi")),
        CompactValue::String("hi".into())
    );
}

#[test]
fn string_equals_smallstr_same_content() {
    assert_eq!(
        CompactValue::String("hi".into()),
        CompactValue::SmallStr(ss("hi"))
    );
}

#[test]
fn smallstr_not_equal_different_string() {
    assert_ne!(
        CompactValue::SmallStr(ss("hi")),
        CompactValue::String("ho".into())
    );
}

// ===== I64 ↔ U64（A-75：负数补码假相等修复）=====

/// A-75：I64(-1) 的补码 0xFFFF...F 不应等于 U64(u64::MAX)（数学上 -1 != 18446744073709551615）。
#[test]
fn a75_negative_i64_not_equal_u64_max() {
    assert_ne!(
        CompactValue::I64(-1),
        CompactValue::U64(u64::MAX),
        "I64(-1) 不应等于 U64(MAX)（A-75 修复）"
    );
}

/// A-75：非负 I64 与数值相等的 U64 应相等。
#[test]
fn a75_non_negative_i64_equals_u64_same_value() {
    assert_eq!(CompactValue::I64(5), CompactValue::U64(5));
    assert_ne!(CompactValue::I64(5), CompactValue::U64(6));
}

/// A-75：I64 负数不等于 U64(0)。
#[test]
fn a75_negative_i64_not_equal_u64_zero() {
    assert_ne!(CompactValue::I64(-1), CompactValue::U64(0));
}

// ===== I64/U64 ↔ F64（BUG-4：>2^53 精度丢失假相等修复）=====

/// BUG-4：I64(2^53+1) 不应等于 F64(2^53)（as f64 把 2^53+1 截断为 2^53 的假阳性）。
#[test]
fn bug4_i64_2pow53_plus_1_not_equal_f64_2pow53() {
    let two_pow_53: i64 = 1 << 53; // 9007199254740992
    assert_ne!(
        CompactValue::I64(two_pow_53 + 1),
        CompactValue::F64(two_pow_53 as f64),
        "I64(2^53+1) 不应等于 F64(2^53)（BUG-4 修复）"
    );
}

/// BUG-4：I64 与 F64 数值相等（F64 是有限整数）时应相等。
#[test]
fn bug4_i64_equals_f64_integer_same_value() {
    assert_eq!(CompactValue::I64(5), CompactValue::F64(5.0));
    assert_eq!(CompactValue::I64(-3), CompactValue::F64(-3.0));
}

/// BUG-4：F64 非整数（fract≠0）时 I64 不相等。
#[test]
fn bug4_i64_not_equal_f64_fractional() {
    assert_ne!(CompactValue::I64(5), CompactValue::F64(5.5));
}

/// BUG-4：U64 不等于负数 F64。
#[test]
fn bug4_u64_not_equal_negative_f64() {
    assert_ne!(CompactValue::U64(5), CompactValue::F64(-5.0));
}

/// BUG-4：U64 与 F64 数值相等（F64 非负有限整数）时相等。
#[test]
fn bug4_u64_equals_f64_non_negative_integer() {
    assert_eq!(CompactValue::U64(100), CompactValue::F64(100.0));
}

// ===== 不同类型不相等（_ => false 兜底）=====

#[test]
fn bool_not_equal_i64() {
    assert_ne!(CompactValue::Bool(true), CompactValue::I64(1));
}

#[test]
fn null_not_equal_i64() {
    assert_ne!(CompactValue::Null, CompactValue::I64(0));
}

#[test]
fn i64_not_equal_string() {
    assert_ne!(CompactValue::I64(5), CompactValue::String("5".into()));
}

// ===== From<&str> / From<String> 阈值分发 =====

/// 短字符串（≤22B）→ SmallStr。
#[test]
fn from_short_string_makes_smallstr() {
    let cv = CompactValue::from("hi");
    assert!(matches!(cv, CompactValue::SmallStr(_)));
}

/// 长字符串（>22B）→ String。
#[test]
fn from_long_string_makes_string() {
    let long = "a".repeat(30);
    let cv = CompactValue::from(long.as_str());
    assert!(matches!(cv, CompactValue::String(_)));
}

/// From<i64> → I64。
#[test]
fn from_i64_makes_i64() {
    let cv = CompactValue::from(42_i64);
    assert!(matches!(cv, CompactValue::I64(42)));
}

/// R15 回归：Decimal128 自等比较曾漏出手工 PartialEq（落 `_ => false` 恒不等，
/// 与 Time 漏臂同族）。scale 是身份一部分（尾零承载 scale 语义）。
#[test]
fn decimal128_equality_including_scale_identity() {
    assert_eq!(CompactValue::Decimal128(250, 2), CompactValue::Decimal128(250, 2));
    assert_ne!(CompactValue::Decimal128(250, 2), CompactValue::Decimal128(250, 0));
    assert_ne!(CompactValue::Decimal128(250, 2), CompactValue::Decimal128(251, 2));
}
