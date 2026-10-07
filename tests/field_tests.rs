//! entity::field 覆盖率驱动集成测试
//!
//! 覆盖目标：`src/entity/field.rs`
//!   - `FieldType` 枚举（6 变体 + `#[serde(rename_all = "lowercase")]`）
//!   - `FieldDef` 结构体（含 `#[serde(default)]` 可选字段）
//!   - `Default for FieldDef`
//!
//! 维度：默认值精确断言 / 全变体构造 / serde 小写重命名往返 / serde(default) 缺字段回填 / proptest 不变量。
//! 对标铁律 16/17。

use proptest::prelude::*;
use serde_json;

use pks_db::entity::{FieldDef, FieldType};

/// 构造一个非默认 FieldDef（所有标志取反，便于往返对比）
fn sample_field_def() -> FieldDef {
    FieldDef {
        name: "phone".into(),
        field_type: FieldType::String,
        primary_key: false,
        nullable: false,
        sensitive: true,
        hidden: true,
        default: Some(serde_json::json!("13800000000")),
        indexed: true,
        zone_map: true,
        embed: true,
        max_length: None,
        auto_increment: false,
        default_expr: None,
}
}

// ════════════════════════════════════════════════════════════════
// Default impl —— 逐字段精确断言
// ════════════════════════════════════════════════════════════════

/// default() 的每个字段必须取约定默认值
#[test]
fn field_def_default_matches_all_specified_values() {
    let d = FieldDef::default();

    assert_eq!(d.name, "", "name 默认空串");
    assert_eq!(d.field_type, FieldType::String, "field_type 默认 String");
    assert!(!d.primary_key, "primary_key 默认 false");
    assert!(d.nullable, "nullable 默认 true");
    assert!(!d.sensitive, "sensitive 默认 false");
    assert!(!d.hidden, "hidden 默认 false");
    assert!(d.default.is_none(), "default 默认 None");
    assert!(!d.indexed, "indexed 默认 false");
    assert!(!d.zone_map, "zone_map 默认 false");
    assert!(!d.embed, "embed 默认 false");
}

/// default() 的 field_type 确为 String 变体
#[test]
fn field_def_default_field_type_is_string() {
    assert_eq!(FieldDef::default().field_type, FieldType::String);
}

// ════════════════════════════════════════════════════════════════
// FieldType —— 全变体构造与判等
// ════════════════════════════════════════════════════════════════

/// 6 个变体两两不等（除自身），PartialEq 正确
#[test]
fn field_type_all_variants_distinct() {
    let variants = [
        FieldType::I64,
        FieldType::F64,
        FieldType::String,
        FieldType::Bool,
        FieldType::Bytes,
        FieldType::Json,
    ];

    // 每个变体等于自身
    for v in &variants {
        assert_eq!(v, v, "变体应自反相等");
    }
    // 不同下标两两不等
    for i in 0..variants.len() {
        for j in (i + 1)..variants.len() {
            assert_ne!(variants[i], variants[j], "不同变体应不等");
        }
    }
}

// ════════════════════════════════════════════════════════════════
// FieldType serde —— rename_all = "lowercase"
// ════════════════════════════════════════════════════════════════

/// 序列化为小写字符串（I64→"i64" …）
#[test]
fn field_type_serializes_to_lowercase_names() {
    assert_eq!(serde_json::to_string(&FieldType::I64).unwrap(), "\"i64\"");
    assert_eq!(serde_json::to_string(&FieldType::F64).unwrap(), "\"f64\"");
    assert_eq!(
        serde_json::to_string(&FieldType::String).unwrap(),
        "\"string\""
    );
    assert_eq!(serde_json::to_string(&FieldType::Bool).unwrap(), "\"bool\"");
    assert_eq!(
        serde_json::to_string(&FieldType::Bytes).unwrap(),
        "\"bytes\""
    );
    assert_eq!(serde_json::to_string(&FieldType::Json).unwrap(), "\"json\"");
}

/// 小写字符串反序列化回对应变体
#[test]
fn field_type_deserializes_from_lowercase_names() {
    assert_eq!(
        serde_json::from_str::<FieldType>("\"i64\"").unwrap(),
        FieldType::I64
    );
    assert_eq!(
        serde_json::from_str::<FieldType>("\"f64\"").unwrap(),
        FieldType::F64
    );
    assert_eq!(
        serde_json::from_str::<FieldType>("\"json\"").unwrap(),
        FieldType::Json
    );
}

/// 大写名称应反序列化失败（rename_all=lowercase 不接受大写）
#[test]
fn field_type_rejects_uppercase_name() {
    assert!(
        serde_json::from_str::<FieldType>("\"I64\"").is_err(),
        "大写 I64 不应被接受"
    );
}

// ════════════════════════════════════════════════════════════════
// FieldDef serde —— 往返 + #[serde(default)] 缺字段回填
// ════════════════════════════════════════════════════════════════

/// 完整 FieldDef 序列化→反序列化往返恒等
#[test]
fn field_def_serde_roundtrip_preserves_all_fields() {
    let original = sample_field_def();

    let json = serde_json::to_string(&original).expect("serialize");
    let restored: FieldDef = serde_json::from_str(&json).expect("deserialize");

    assert_eq!(restored.name, original.name);
    assert_eq!(restored.field_type, original.field_type);
    assert_eq!(restored.primary_key, original.primary_key);
    assert_eq!(restored.nullable, original.nullable);
    assert_eq!(restored.sensitive, original.sensitive);
    assert_eq!(restored.hidden, original.hidden);
    assert_eq!(restored.default, original.default);
    assert_eq!(restored.indexed, original.indexed);
    assert_eq!(restored.zone_map, original.zone_map);
    assert_eq!(restored.embed, original.embed);
}

/// JSON 缺省 `#[serde(default)]` 字段时回填默认值（hidden/indexed/zone_map/embed → false）
#[test]
fn field_def_serde_fills_defaults_for_missing_optional_fields() {
    // 仅提供 name + field_type，其余带 #[serde(default)] 的字段应回填
    let json = r#"{"name":"age","field_type":"i64","primary_key":true,"nullable":false,"sensitive":false,"default":null}"#;

    let fd: FieldDef = serde_json::from_str(json).expect("deserialize");

    assert_eq!(fd.name, "age");
    assert_eq!(fd.field_type, FieldType::I64);
    assert!(fd.primary_key);
    assert!(!fd.nullable);
    // 缺省字段 → serde(default) → false
    assert!(!fd.hidden, "hidden 缺省应回填 false");
    assert!(!fd.indexed, "indexed 缺省应回填 false");
    assert!(!fd.zone_map, "zone_map 缺省应回填 false");
    assert!(!fd.embed, "embed 缺省应回填 false");
}

/// default None 序列化为 JSON null，往返后仍为 None
#[test]
fn field_def_default_none_roundtrips_as_json_null() {
    let mut fd = sample_field_def();
    fd.default = None;

    let json = serde_json::to_string(&fd).expect("serialize");
    assert!(json.contains("\"default\":null"), "None 应序列化为 null");

    let restored: FieldDef = serde_json::from_str(&json).expect("deserialize");
    assert!(restored.default.is_none());
}

// ════════════════════════════════════════════════════════════════
// proptest —— 不变量验证
// ════════════════════════════════════════════════════════════════

/// 不变量：FieldType 所有变体 serde 往返恒等（小写名）
#[test]
fn proptest_field_type_roundtrip_identity() {
    proptest!(|(idx in 0u8..6)| {
        let original = match idx {
            0 => FieldType::I64,
            1 => FieldType::F64,
            2 => FieldType::String,
            3 => FieldType::Bool,
            4 => FieldType::Bytes,
            _ => FieldType::Json,
        };
        let json = serde_json::to_string(&original).expect("serialize");
        let restored: FieldType = serde_json::from_str(&json).expect("deserialize");
        prop_assert_eq!(restored, original);
    });
}

/// 不变量：FieldDef 标志位任意组合，serde 往返恒等
#[test]
fn proptest_field_def_flags_roundtrip_identity() {
    proptest!(|(
        primary_key in any::<bool>(),
        nullable in any::<bool>(),
        sensitive in any::<bool>(),
        hidden in any::<bool>(),
        indexed in any::<bool>(),
        zone_map in any::<bool>(),
        embed in any::<bool>()
    )| {
        let original = FieldDef {
            name: "x".into(),
            field_type: FieldType::Bool,
            primary_key,
            nullable,
            sensitive,
            hidden,
            default: None,
            indexed,
            zone_map,
            embed,
            max_length: None,
            auto_increment: false,

                default_expr: None,
};
        let json = serde_json::to_string(&original).expect("serialize");
        let restored: FieldDef = serde_json::from_str(&json).expect("deserialize");
        prop_assert_eq!(restored.primary_key, primary_key);
        prop_assert_eq!(restored.nullable, nullable);
        prop_assert_eq!(restored.sensitive, sensitive);
        prop_assert_eq!(restored.hidden, hidden);
        prop_assert_eq!(restored.indexed, indexed);
        prop_assert_eq!(restored.zone_map, zone_map);
        prop_assert_eq!(restored.embed, embed);
    });
}
