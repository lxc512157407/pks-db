//! entity/relation.rs 覆盖率驱动测试
//!
//! 测试目标：RelationDef / AccessLevel / NamespaceMode 纯数据结构
//! 铁律 16/17：集成测试放 tests/；AAA 三段式 + 精确断言

use pks_db::entity::relation::{AccessLevel, NamespaceMode, RelationDef};

// ========================================================================
// RelationDef 测试
// ========================================================================

/// 构造全字段 RelationDef
#[test]
fn relation_def_construct_all_fields() {
    // Arrange
    let def = RelationDef {
        target_table: "orders".into(),
        key: "user_id".into(),
        target_key: "id".into(),
        access: AccessLevel::Auto,
    };

    // Assert
    assert_eq!(def.target_table, "orders");
    assert_eq!(def.key, "user_id");
    assert_eq!(def.target_key, "id");
    assert_eq!(def.access, AccessLevel::Auto);
}

/// serde 序列化 roundtrip（AccessLevel::Explicit）
#[test]
fn relation_def_serde_roundtrip_explicit() {
    // Arrange
    let def = RelationDef {
        target_table: "products".into(),
        key: "category_id".into(),
        target_key: "cat_id".into(),
        access: AccessLevel::Explicit,
    };

    // Act
    let json = serde_json::to_value(&def).expect("序列化失败");
    let restored: RelationDef = serde_json::from_value(json).expect("反序列化失败");

    // Assert
    assert_eq!(restored.target_table, "products");
    assert_eq!(restored.key, "category_id");
    assert_eq!(restored.target_key, "cat_id");
    assert_eq!(restored.access, AccessLevel::Explicit);
}

/// serde 序列化 roundtrip（AccessLevel::Private）
#[test]
fn relation_def_serde_roundtrip_private() {
    // Arrange
    let def = RelationDef {
        target_table: "secrets".into(),
        key: "owner".into(),
        target_key: "uid".into(),
        access: AccessLevel::Private,
    };

    // Act
    let json = serde_json::to_value(&def).expect("序列化失败");
    let restored: RelationDef = serde_json::from_value(json).expect("反序列化失败");

    // Assert
    assert_eq!(restored.access, AccessLevel::Private);
}

/// Clone 保持字段一致
#[test]
fn relation_def_clone_preserves_fields() {
    // Arrange
    let original = RelationDef {
        target_table: "T".into(),
        key: "K".into(),
        target_key: "TK".into(),
        access: AccessLevel::Auto,
    };

    // Act
    let cloned = original.clone();

    // Assert
    assert_eq!(cloned.target_table, "T");
    assert_eq!(cloned.key, "K");
    assert_eq!(cloned.access, AccessLevel::Auto);
}

/// Debug 输出包含字段名
#[test]
fn relation_def_debug_contains_fields() {
    // Arrange
    let def = RelationDef {
        target_table: "debug_table".into(),
        key: "dk".into(),
        target_key: "dtk".into(),
        access: AccessLevel::Explicit,
    };

    // Act
    let debug_str = format!("{:?}", def);

    // Assert
    assert!(
        debug_str.contains("debug_table"),
        "Debug 应包含 target_table"
    );
    assert!(debug_str.contains("dk"), "Debug 应包含 key");
    assert!(debug_str.contains("Explicit"), "Debug 应包含 access 变体");
}

// ========================================================================
// AccessLevel 测试
// ========================================================================

/// 三个变体 PartialEq 正确比较
#[test]
fn access_level_partial_eq() {
    assert_eq!(AccessLevel::Auto, AccessLevel::Auto);
    assert_eq!(AccessLevel::Explicit, AccessLevel::Explicit);
    assert_eq!(AccessLevel::Private, AccessLevel::Private);
    assert_ne!(AccessLevel::Auto, AccessLevel::Explicit);
    assert_ne!(AccessLevel::Auto, AccessLevel::Private);
    assert_ne!(AccessLevel::Explicit, AccessLevel::Private);
}

/// serde lowercase: "auto" → AccessLevel::Auto
#[test]
fn access_level_deserialize_auto() {
    let v: AccessLevel = serde_json::from_str("\"auto\"").expect("反序列化失败");
    assert_eq!(v, AccessLevel::Auto);
}

/// serde lowercase: "explicit" → AccessLevel::Explicit
#[test]
fn access_level_deserialize_explicit() {
    let v: AccessLevel = serde_json::from_str("\"explicit\"").expect("反序列化失败");
    assert_eq!(v, AccessLevel::Explicit);
}

/// serde lowercase: "private" → AccessLevel::Private
#[test]
fn access_level_deserialize_private() {
    let v: AccessLevel = serde_json::from_str("\"private\"").expect("反序列化失败");
    assert_eq!(v, AccessLevel::Private);
}

/// 大写 "Auto" 反序列化失败（rename_all="lowercase"）
#[test]
fn access_level_rejects_uppercase() {
    let result: Result<AccessLevel, _> = serde_json::from_str("\"Auto\"");
    assert!(
        result.is_err(),
        "AccessLevel #[serde(rename_all=\"lowercase\")] 应拒绝大写 Auto"
    );
}

/// 未知变体反序列化失败
#[test]
fn access_level_rejects_unknown_variant() {
    let result: Result<AccessLevel, _> = serde_json::from_str("\"superuser\"");
    assert!(result.is_err(), "未知变体应反序列化失败");
}

/// Clone 一致性
#[test]
fn access_level_clone_eq() {
    for level in [
        AccessLevel::Auto,
        AccessLevel::Explicit,
        AccessLevel::Private,
    ] {
        let cloned = level.clone();
        assert_eq!(cloned, level, "clone 应与原值相等");
    }
}

/// Debug 输出
#[test]
fn access_level_debug_output() {
    assert_eq!(format!("{:?}", AccessLevel::Auto), "Auto");
    assert_eq!(format!("{:?}", AccessLevel::Explicit), "Explicit");
    assert_eq!(format!("{:?}", AccessLevel::Private), "Private");
}

// ========================================================================
// NamespaceMode 测试
// ========================================================================

/// Default 为 Region
#[test]
fn namespace_mode_default_is_region() {
    // Arrange & Act
    let default = NamespaceMode::default();

    // Assert
    assert_eq!(default, NamespaceMode::Region);
}

/// serde lowercase: "region" → NamespaceMode::Region
#[test]
fn namespace_mode_deserialize_region() {
    let v: NamespaceMode = serde_json::from_str("\"region\"").expect("反序列化失败");
    assert_eq!(v, NamespaceMode::Region);
}

/// serde lowercase: "legacy" → NamespaceMode::Legacy
#[test]
fn namespace_mode_deserialize_legacy() {
    let v: NamespaceMode = serde_json::from_str("\"legacy\"").expect("反序列化失败");
    assert_eq!(v, NamespaceMode::Legacy);
}

/// 大写变体反序列化失败
#[test]
fn namespace_mode_rejects_uppercase() {
    let result: Result<NamespaceMode, _> = serde_json::from_str("\"Legacy\"");
    assert!(result.is_err(), "NamespaceMode 小写规则应拒绝 Legacy");
}

/// 未知变体反序列化失败
#[test]
fn namespace_mode_rejects_unknown() {
    let result: Result<NamespaceMode, _> = serde_json::from_str("\"cloud\"");
    assert!(result.is_err(), "未知变体应失败");
}

/// Clone + PartialEq
#[test]
fn namespace_mode_clone_and_eq() {
    let original = NamespaceMode::Legacy;
    let cloned = original.clone();
    assert_eq!(cloned, NamespaceMode::Legacy);
    assert_ne!(cloned, NamespaceMode::Region);
}

/// Debug 输出
#[test]
fn namespace_mode_debug_output() {
    assert_eq!(format!("{:?}", NamespaceMode::Region), "Region");
    assert_eq!(format!("{:?}", NamespaceMode::Legacy), "Legacy");
}
