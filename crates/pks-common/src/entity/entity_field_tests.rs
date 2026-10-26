//! entity/field.rs 覆盖率驱动测试
//!
//! 测试目标：FieldType 枚举基础 6 变体（枚举现共 17 变体，日期时间/Decimal/
//! Enum/Array/Struct/Uuid/Serial/Vector/Interval 由各自专项测试覆盖）+
//! FieldDef struct 字段（现共 13 字段，本文件触碰其中 10 个基础字段）+ Default
//! 铁律 16/17：集成测试放 tests/；AAA 三段式 + 精确断言

use crate::entity::field::{FieldDef, FieldType};

// ========================================================================
// FieldType — 基础 6 变体（全枚举 17 变体的基础子集）
// ========================================================================

/// PartialEq：所有变体自等，跨变体不等
#[test]
fn field_type_partial_eq_all_variants() {
    let all = [
        FieldType::I64,
        FieldType::F64,
        FieldType::String,
        FieldType::Bool,
        FieldType::Bytes,
        FieldType::Json,
    ];
    for (i, a) in all.iter().enumerate() {
        assert_eq!(a, a, "{:?} 应等于自身", a);
        for (j, b) in all.iter().enumerate() {
            if i != j {
                assert_ne!(a, b, "{:?} 不应等于 {:?}", a, b);
            }
        }
    }
}

/// serde lowercase: "i64" → FieldType::I64
#[test]
fn field_type_deserialize_i64_lowercase() {
    let v: FieldType = serde_json::from_str("\"i64\"").expect("i64 反序列化失败");
    assert_eq!(v, FieldType::I64);
}

/// serde lowercase: "f64" → FieldType::F64
#[test]
fn field_type_deserialize_f64_lowercase() {
    let v: FieldType = serde_json::from_str("\"f64\"").expect("f64 反序列化失败");
    assert_eq!(v, FieldType::F64);
}

/// serde lowercase: "string" → FieldType::String
#[test]
fn field_type_deserialize_string_lowercase() {
    let v: FieldType = serde_json::from_str("\"string\"").expect("string 反序列化失败");
    assert_eq!(v, FieldType::String);
}

/// serde lowercase: "bool" → FieldType::Bool
#[test]
fn field_type_deserialize_bool_lowercase() {
    let v: FieldType = serde_json::from_str("\"bool\"").expect("bool 反序列化失败");
    assert_eq!(v, FieldType::Bool);
}

/// serde lowercase: "bytes" → FieldType::Bytes
#[test]
fn field_type_deserialize_bytes_lowercase() {
    let v: FieldType = serde_json::from_str("\"bytes\"").expect("bytes 反序列化失败");
    assert_eq!(v, FieldType::Bytes);
}

/// serde lowercase: "json" → FieldType::Json
#[test]
fn field_type_deserialize_json_lowercase() {
    let v: FieldType = serde_json::from_str("\"json\"").expect("json 反序列化失败");
    assert_eq!(v, FieldType::Json);
}

/// 大写变体反序列化失败（rename_all="lowercase"）
#[test]
fn field_type_rejects_uppercase() {
    for upper in ["I64", "F64", "String", "Bool", "Bytes", "Json"] {
        let result: Result<FieldType, _> = serde_json::from_str(&format!("\"{}\"", upper));
        assert!(result.is_err(), "FieldType 应拒绝大写 {}", upper);
    }
}

/// 未知变体反序列化失败
#[test]
fn field_type_rejects_unknown_variant() {
    let result: Result<FieldType, _> = serde_json::from_str("\"enum\"");
    assert!(result.is_err(), "未知变体应反序列化失败");
}

/// Clone 一致性
#[test]
fn field_type_clone_consistency() {
    let all = [
        FieldType::I64,
        FieldType::F64,
        FieldType::String,
        FieldType::Bool,
        FieldType::Bytes,
        FieldType::Json,
    ];
    for ft in all {
        let cloned = ft.clone();
        assert_eq!(cloned, ft, "{:?} clone 应与原值相等", ft);
    }
}

/// Debug 输出
#[test]
fn field_type_debug_output() {
    assert_eq!(format!("{:?}", FieldType::I64), "I64");
    assert_eq!(format!("{:?}", FieldType::F64), "F64");
    assert_eq!(format!("{:?}", FieldType::String), "String");
    assert_eq!(format!("{:?}", FieldType::Bool), "Bool");
    assert_eq!(format!("{:?}", FieldType::Bytes), "Bytes");
    assert_eq!(format!("{:?}", FieldType::Json), "Json");
}

/// serde roundtrip 序列化→反序列化一致性
#[test]
fn field_type_serde_roundtrip_all() {
    let all = [
        FieldType::I64,
        FieldType::F64,
        FieldType::String,
        FieldType::Bool,
        FieldType::Bytes,
        FieldType::Json,
    ];
    for ft in all {
        let json = serde_json::to_value(&ft).expect("序列化失败");
        let restored: FieldType = serde_json::from_value(json).expect("反序列化失败");
        assert_eq!(restored, ft, "{:?} roundtrip 应一致", ft);
    }
}

// ========================================================================
// FieldDef — 10 字段 struct + Default
// ========================================================================

/// Default 全字段精确值
#[test]
fn field_def_default_precise_values() {
    // Arrange & Act
    let d = FieldDef::default();

    // Assert — 10 字段精确断言
    assert_eq!(d.name, "");
    assert_eq!(d.field_type, FieldType::String);
    assert!(!d.primary_key, "primary_key 默认 false");
    assert!(d.nullable, "nullable 默认 true");
    assert!(!d.sensitive);
    assert!(!d.hidden);
    assert_eq!(d.default, None);
    assert!(!d.indexed);
    assert!(!d.zone_map);
    assert!(!d.embed);
}

/// 构造全字段非默认值
#[test]
fn field_def_construct_all_fields() {
    // Arrange
    let default_val = serde_json::Value::Number(42.into());
    let def = FieldDef {
            narrow_float: false,
            range_text: false,
        name: "age".into(),
        field_type: FieldType::I64,
        primary_key: false,
        nullable: false,
        sensitive: true,
        hidden: false,
        default: Some(default_val.clone()),
        default_expr: None,
        indexed: true,
        zone_map: true,
        json_gin: false,
        embed: false,
        max_length: None,
        auto_increment: false,
    };

    // Assert
    assert_eq!(def.name, "age");
    assert_eq!(def.field_type, FieldType::I64);
    assert!(!def.primary_key);
    assert!(!def.nullable);
    assert!(def.sensitive);
    assert!(!def.hidden);
    assert_eq!(def.default, Some(default_val));
    assert!(def.indexed);
    assert!(def.zone_map);
    assert!(!def.embed);
}

/// serde roundtrip 全字段显式
#[test]
fn field_def_serde_roundtrip_full() {
    // Arrange
    let original = FieldDef {
            narrow_float: false,
            range_text: false,
        name: "score".into(),
        field_type: FieldType::F64,
        primary_key: false,
        nullable: true,
        sensitive: false,
        hidden: true,
        default: Some(serde_json::Value::Number(
            serde_json::Number::from_f64(99.5).unwrap(),
        )),
        // G-07：函数默认值表达式随 serde 往返保留
        default_expr: Some("CURRENT_TIMESTAMP".into()),
        indexed: false,
        zone_map: true,
        json_gin: false,
        embed: true,
        max_length: None,
        auto_increment: false,
    };

    // Act
    let json = serde_json::to_value(&original).expect("序列化失败");
    let restored: FieldDef = serde_json::from_value(json).expect("反序列化失败");

    // Assert
    assert_eq!(restored.name, "score");
    assert_eq!(restored.field_type, FieldType::F64);
    assert!(restored.hidden, "hidden 应保留 true");
    assert_eq!(restored.default_expr.as_deref(), Some("CURRENT_TIMESTAMP"), "default_expr 应随 serde 往返保留");
    assert!(restored.zone_map);
    assert!(restored.embed);
}

/// #[serde(default)] 字段缺失时回退为 false
#[test]
fn field_def_deserialize_missing_default_fields() {
    // Arrange — JSON 不含 hidden/indexed/zone_map/embed
    let json = r#"{
        "name": "title",
        "field_type": "string",
        "primary_key": true,
        "nullable": false,
        "sensitive": false,
        "default": null
    }"#;

    // Act
    let def: FieldDef = serde_json::from_str(json).expect("反序列化失败");

    // Assert — 显式字段
    assert_eq!(def.name, "title");
    assert_eq!(def.field_type, FieldType::String);
    assert!(def.primary_key);
    assert!(!def.nullable);
    // #[serde(default)] 字段应回退为 false
    assert!(!def.hidden, "hidden 缺失应 default=false");
    assert!(!def.indexed, "indexed 缺失应 default=false");
    assert!(!def.zone_map, "zone_map 缺失应 default=false");
    assert!(!def.embed, "embed 缺失应 default=false");
}

/// Clone 保持所有字段
#[test]
fn field_def_clone_preserves_all_fields() {
    // Arrange
    let original = FieldDef {
            narrow_float: false,
            range_text: false,
        name: "cloned_field".into(),
        field_type: FieldType::Bytes,
        primary_key: true,
        nullable: false,
        sensitive: true,
        hidden: true,
        default: Some(serde_json::Value::String("default_str".into())),
        default_expr: None,
        indexed: true,
        zone_map: false,
        json_gin: false,
        embed: false,
        max_length: None,
        auto_increment: false,
    };

    // Act
    let cloned = original.clone();

    // Assert
    assert_eq!(cloned.name, original.name);
    assert_eq!(cloned.field_type, original.field_type);
    assert_eq!(cloned.primary_key, original.primary_key);
    assert_eq!(cloned.nullable, original.nullable);
    assert_eq!(cloned.sensitive, original.sensitive);
    assert_eq!(cloned.hidden, original.hidden);
    assert_eq!(cloned.default, original.default);
    assert_eq!(cloned.indexed, original.indexed);
    assert_eq!(cloned.zone_map, original.zone_map);
    assert_eq!(cloned.embed, original.embed);
}

/// Debug 输出包含字段名和关键值
#[test]
fn field_def_debug_contains_fields() {
    // Arrange
    let def = FieldDef {
            narrow_float: false,
            range_text: false,
        name: "debug_field".into(),
        field_type: FieldType::Json,
        primary_key: false,
        nullable: true,
        sensitive: false,
        hidden: false,
        default: None,
        default_expr: None,
        indexed: true,
        zone_map: false,
        json_gin: false,
        embed: true,
        max_length: None,
        auto_increment: false,
    };

    // Act
    let debug_str = format!("{:?}", def);

    // Assert
    assert!(debug_str.contains("debug_field"), "Debug 应包含 name");
    assert!(debug_str.contains("Json"), "Debug 应包含 field_type Json");
    assert!(debug_str.contains("indexed"), "Debug 应包含 indexed");
    assert!(debug_str.contains("embed"), "Debug 应包含 embed");
}

/// default 字段为 None 时的 serde roundtrip
#[test]
fn field_def_default_none_roundtrip() {
    // Arrange
    let original = FieldDef {
            narrow_float: false,
            range_text: false,
        name: "optional_field".into(),
        field_type: FieldType::String,
        primary_key: false,
        nullable: true,
        sensitive: false,
        hidden: false,
        default: None,
        default_expr: None,
        indexed: false,
        zone_map: false,
        json_gin: false,
        embed: false,
        max_length: None,
        auto_increment: false,
    };

    // Act
    let json = serde_json::to_value(&original).expect("序列化失败");
    let restored: FieldDef = serde_json::from_value(json).expect("反序列化失败");

    // Assert
    assert_eq!(restored.name, "optional_field");
    assert_eq!(restored.default, None);
}
