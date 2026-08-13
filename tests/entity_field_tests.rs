#![allow(clippy::cognitive_complexity)]
//! entity/field.rs FieldType PartialEq + FieldDef 加固测试
//!
//! 对标源文件：src/entity/field.rs（FieldType 手写 PartialEq + FieldDef::default）。
//! 定位：FieldType 的 PartialEq 各变体分支（Decimal/Enum/Array/Struct/neq）此前未直接测试，
//! 仅靠 entity_entity_def_tests 间接覆盖部分（45%）。
//!
//! 加固要点（test-quality-hardening 7 步）：
//! - 步骤 B：覆盖 PartialEq 全分支（同类相等 / 异类不等 / 结构变体逐字段比较）
//! - 步骤 C：proptest ≥3（自反性 / 对称性 / 传递一致性）
//! - 步骤 D：表驱动参数化（铁律 22）

use pks_db::entity::{FieldDef, FieldType};
use proptest::prelude::*;

// ===========================================================================
// 基础标量类型：自反 + 异类不等（步骤 D 表驱动）
// ===========================================================================

#[test]
fn basic_scalar_types_equal_themselves_and_differ_from_others() {
    use FieldType::*;
    let basics = [I64, F64, String, Bool, Bytes, Json];
    // 自反
    for b in &basics {
        assert_eq!(*b, *b, "{b:?} 应自反相等");
    }
    // 异类两两不等
    for i in 0..basics.len() {
        for j in 0..basics.len() {
            if i != j {
                assert_ne!(&basics[i], &basics[j], "不同标量类型应不等");
            }
        }
    }
}

#[test]
fn date_timestamp_uuid_serial_equal_themselves_and_differ() {
    use FieldType::*;
    let tagged = [Date, Timestamp, Uuid, Serial];
    for t in tagged {
        assert_eq!(t, t);
    }
    // 跨标量也不等
    assert_ne!(Date, I64);
    assert_ne!(Timestamp, Date);
    assert_ne!(Uuid, Serial);
}

// ===========================================================================
// Decimal PartialEq
// ===========================================================================

#[test]
fn decimal_eq_compares_precision_and_scale() {
    use FieldType::Decimal;
    // 同 precision/scale → 相等
    assert_eq!(
        Decimal {
            precision: 10,
            scale: 2
        },
        Decimal {
            precision: 10,
            scale: 2
        }
    );
    // precision 不同 → 不等
    assert_ne!(
        Decimal {
            precision: 10,
            scale: 2
        },
        Decimal {
            precision: 12,
            scale: 2
        }
    );
    // scale 不同 → 不等
    assert_ne!(
        Decimal {
            precision: 10,
            scale: 2
        },
        Decimal {
            precision: 10,
            scale: 4
        }
    );
}

// ===========================================================================
// Enum PartialEq
// ===========================================================================

#[test]
fn enum_eq_compares_values_sequence() {
    use FieldType::Enum;
    assert_eq!(
        Enum {
            values: vec!["A".into(), "B".into()]
        },
        Enum {
            values: vec!["A".into(), "B".into()]
        }
    );
    // 值不同 → 不等
    assert_ne!(
        Enum {
            values: vec!["A".into(), "B".into()]
        },
        Enum {
            values: vec!["A".into(), "C".into()]
        }
    );
    // 长度不同 → 不等
    assert_ne!(
        Enum {
            values: vec!["A".into()]
        },
        Enum {
            values: vec!["A".into(), "B".into()]
        }
    );
    // 顺序不同 → 不等（zip 逐位比较）
    assert_ne!(
        Enum {
            values: vec!["A".into(), "B".into()]
        },
        Enum {
            values: vec!["B".into(), "A".into()]
        }
    );
}

// ===========================================================================
// Array PartialEq
// ===========================================================================

#[test]
fn array_eq_compares_element_type_and_length() {
    use FieldType::{Array, I64, String};
    // 相同 element_type + 都 None → 相等
    assert_eq!(
        Array {
            element_type: Box::new(I64),
            length: None
        },
        Array {
            element_type: Box::new(I64),
            length: None
        }
    );
    // element_type 不同 → 不等
    assert_ne!(
        Array {
            element_type: Box::new(I64),
            length: None
        },
        Array {
            element_type: Box::new(String),
            length: None
        }
    );
    // length 不同（None vs Some）→ 不等
    assert_ne!(
        Array {
            element_type: Box::new(I64),
            length: None
        },
        Array {
            element_type: Box::new(I64),
            length: Some(8)
        }
    );
    // length 都 Some 且相等 → 相等
    assert_eq!(
        Array {
            element_type: Box::new(I64),
            length: Some(8)
        },
        Array {
            element_type: Box::new(I64),
            length: Some(8)
        }
    );
    // length 都 Some 但不等 → 不等
    assert_ne!(
        Array {
            element_type: Box::new(I64),
            length: Some(8)
        },
        Array {
            element_type: Box::new(I64),
            length: Some(16)
        }
    );
}

// ===========================================================================
// Struct PartialEq（简化比较：字段数 + 每字段 name 与 field_type）
// ===========================================================================

fn fd(name: &str, ft: FieldType) -> FieldDef {
    FieldDef {
        name: name.into(),
        field_type: ft,
        ..Default::default()
    }
}

#[test]
fn struct_eq_compares_field_count_name_and_type() {
    use FieldType::{I64, String, Struct};
    // 相同字段 → 相等
    assert_eq!(
        Struct {
            fields: vec![fd("id", I64)]
        },
        Struct {
            fields: vec![fd("id", I64)]
        }
    );
    // 字段数不同 → 不等
    assert_ne!(
        Struct {
            fields: vec![fd("id", I64)]
        },
        Struct {
            fields: vec![fd("id", I64), fd("name", String)]
        }
    );
    // 字段名不同 → 不等
    assert_ne!(
        Struct {
            fields: vec![fd("id", I64)]
        },
        Struct {
            fields: vec![fd("uid", I64)]
        }
    );
    // 字段类型不同 → 不等
    assert_ne!(
        Struct {
            fields: vec![fd("id", I64)]
        },
        Struct {
            fields: vec![fd("id", String)]
        }
    );
}

/// 跨大类变体互不相等（覆盖 `_ => false` 兜底）。
#[test]
fn different_variant_kinds_are_never_equal() {
    use FieldType::*;
    assert_ne!(
        I64,
        Decimal {
            precision: 1,
            scale: 0
        }
    );
    assert_ne!(
        Enum { values: vec![] },
        Array {
            element_type: Box::new(I64),
            length: None
        }
    );
    assert_ne!(Struct { fields: vec![] }, Uuid);
    assert_ne!(
        Date,
        Decimal {
            precision: 1,
            scale: 0
        }
    );
}

// ===========================================================================
// FieldDef::default
// ===========================================================================

#[test]
fn field_def_default_has_expected_values() {
    let d = FieldDef::default();
    assert_eq!(d.name, "");
    assert_eq!(d.field_type, FieldType::String);
    assert!(!d.primary_key);
    assert!(d.nullable, "默认应可空");
    assert!(!d.sensitive);
    assert!(!d.hidden);
    assert!(!d.indexed);
    assert!(!d.zone_map);
    assert!(!d.embed);
    assert!(d.default.is_none());
}

// ===========================================================================
// proptest 不变量（步骤 C，≥3）
// ===========================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// C1 自反性：任意 Decimal 构造 a == a 恒成立。
    #[test]
    fn decimal_partial_eq_is_reflexive(p in 1u8..38, s in 0u8..37) {
        let a = FieldType::Decimal { precision: p, scale: s.min(p.saturating_sub(1)) };
        prop_assert!(a == a, "Decimal 自反性");
    }

    /// C2 对称性：a == b ⟺ b == a（Enum）。
    #[test]
    fn enum_partial_eq_is_symmetric(n in 0u8..8) {
        let vals: Vec<String> = (0..n).map(|i| format!("v{i}")).collect();
        let a = FieldType::Enum { values: vals.clone() };
        let b = FieldType::Enum { values: vals };
        prop_assert_eq!(a == b, b == a, "Enum 对称性");
        prop_assert!(a == b);
    }

    /// C3 serde 往返保等：序列化再反序列化后相等（基础标量类型）。
    #[test]
    fn field_type_serde_roundtrip_preserves_equality(tag in 0u8..6) {
        let ft = match tag {
            0 => FieldType::I64,
            1 => FieldType::F64,
            2 => FieldType::String,
            3 => FieldType::Bool,
            4 => FieldType::Bytes,
            _ => FieldType::Json,
        };
        let json = serde_json::to_string(&ft).expect("序列化");
        let back: FieldType = serde_json::from_str(&json).expect("反序列化");
        let msg = format!("serde 往返应保等（{json}）");
        prop_assert_eq!(back, ft, "{}", msg);
    }
}
