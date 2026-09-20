#![allow(clippy::cognitive_complexity)]
/// entity::schema 模块覆盖率测试
/// 测试目标：
/// - `serialize_entity` / `deserialize_entity` 往返一致性
/// - `deserialize_entity` 错误路径（损坏字节）
/// - `SCHEMA_NAMESPACE` 常量
use pks_db::entity::entity_def::EntityDef;
use pks_db::entity::field::{FieldDef, FieldType};
use pks_db::entity::relation::{AccessLevel, RelationDef};
use pks_db::entity::schema::{SCHEMA_NAMESPACE, deserialize_entity, serialize_entity};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Fixture helpers
// ---------------------------------------------------------------------------

fn make_simple_entity() -> EntityDef {
    EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                ..Default::default()
            },
        ],
        relations: {
            let mut m = HashMap::new();
            m.insert(
                "posts".to_string(),
                RelationDef {
                    target_table: "posts".to_string(),
                    key: "id".to_string(),
                    target_key: "user_id".to_string(),
                    access: AccessLevel::Auto,
                },
            );
            m
        },
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// SCHEMA_NAMESPACE 常量
// ---------------------------------------------------------------------------

#[test]
fn schema_namespace_is_underscore_schema() {
    assert_eq!(
        SCHEMA_NAMESPACE, "__schema",
        "SCHEMA_NAMESPACE 必须是 __schema"
    );
}

// ---------------------------------------------------------------------------
// serialize_entity 正常路径
// ---------------------------------------------------------------------------

#[test]
fn serialize_entity_returns_bytes() {
    let def = make_simple_entity();

    let result = serialize_entity(&def);

    assert!(result.is_ok(), "有效 EntityDef 序列化必须成功");
    let bytes = result.unwrap();
    assert!(!bytes.is_empty(), "序列化输出不能为空");
}

// ---------------------------------------------------------------------------
// deserialize_entity 正常路径
// ---------------------------------------------------------------------------

#[test]
fn deserialize_entity_returns_entity() {
    let def = make_simple_entity();
    let bytes = serialize_entity(&def).expect("序列化失败");

    let result = deserialize_entity(&bytes);

    assert!(
        result.is_ok(),
        "有效字节反序列化必须成功: {:?}",
        result.err()
    );
}

// ---------------------------------------------------------------------------
// 往返一致性
// ---------------------------------------------------------------------------

#[test]
fn roundtrip_preserves_all_fields() {
    let original = make_simple_entity();
    let bytes = serialize_entity(&original).expect("序列化失败");
    let restored = deserialize_entity(&bytes).expect("反序列化失败");

    assert_eq!(
        restored.table_name, original.table_name,
        "table_name 必须一致"
    );
    assert_eq!(
        restored.fields.len(),
        original.fields.len(),
        "fields 长度必须一致"
    );
    for (i, (restored_f, orig_f)) in restored
        .fields
        .iter()
        .zip(original.fields.iter())
        .enumerate()
    {
        assert_eq!(restored_f.name, orig_f.name, "fields[{}].name 必须一致", i);
        assert_eq!(
            restored_f.field_type, orig_f.field_type,
            "fields[{}].field_type 必须一致",
            i
        );
        assert_eq!(
            restored_f.primary_key, orig_f.primary_key,
            "fields[{}].primary_key 必须一致",
            i
        );
    }
    assert_eq!(
        restored.relations.len(),
        original.relations.len(),
        "relations 长度必须一致"
    );
    for key in original.relations.keys() {
        assert!(
            restored.relations.contains_key(key),
            "relations 必须包含 key '{}'",
            key
        );
        let r_orig = &original.relations[key];
        let r_restored = &restored.relations[key];
        assert_eq!(
            r_restored.target_table, r_orig.target_table,
            "relation[{}].target_table 必须一致",
            key
        );
    }
}

#[test]
fn roundtrip_default_entity_def() {
    let original = EntityDef::default();
    let bytes = serialize_entity(&original).expect("序列化失败");
    let restored = deserialize_entity(&bytes).expect("反序列化失败");

    assert_eq!(
        restored.table_name, "",
        "default EntityDef table_name 应为空字符串"
    );
    assert!(
        restored.fields.is_empty(),
        "default EntityDef fields 应为空"
    );
    assert!(
        restored.relations.is_empty(),
        "default EntityDef relations 应为空"
    );
}

#[test]
fn roundtrip_entity_with_all_field_types() {
    let original = EntityDef {
        table_name: "all_types".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "f_i64".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                indexed: true,
                zone_map: true,
                ..Default::default()
            },
            FieldDef {
                name: "f_f64".to_string(),
                field_type: FieldType::F64,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "f_str".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                embed: true,
                max_length: None,
                ..Default::default()
            },
            FieldDef {
                name: "f_bool".to_string(),
                field_type: FieldType::Bool,
                primary_key: false,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "f_bytes".to_string(),
                field_type: FieldType::Bytes,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "f_json".to_string(),
                field_type: FieldType::Json,
                primary_key: false,
                nullable: true,
                hidden: true,
                sensitive: true,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        ..Default::default()
    };
    let bytes = serialize_entity(&original).expect("序列化失败");
    let restored = deserialize_entity(&bytes).expect("反序列化失败");

    assert_eq!(
        restored.fields.len(),
        6,
        "所有 6 种字段类型必须 roundtrip 成功"
    );
    assert_eq!(
        restored.fields[0].field_type,
        FieldType::I64,
        "I64 类型必须保留"
    );
    assert_eq!(
        restored.fields[1].field_type,
        FieldType::F64,
        "F64 类型必须保留"
    );
    assert_eq!(
        restored.fields[2].field_type,
        FieldType::String,
        "String 类型必须保留"
    );
    assert_eq!(
        restored.fields[3].field_type,
        FieldType::Bool,
        "Bool 类型必须保留"
    );
    assert_eq!(
        restored.fields[4].field_type,
        FieldType::Bytes,
        "Bytes 类型必须保留"
    );
    assert_eq!(
        restored.fields[5].field_type,
        FieldType::Json,
        "Json 类型必须保留"
    );
}

#[test]
fn roundtrip_entity_with_multiple_relations() {
    let mut relations = HashMap::new();
    relations.insert(
        "comments".to_string(),
        RelationDef {
            target_table: "comments".to_string(),
            key: "id".to_string(),
            target_key: "post_id".to_string(),
            access: AccessLevel::Auto,
        },
    );
    relations.insert(
        "likes".to_string(),
        RelationDef {
            target_table: "likes".to_string(),
            key: "id".to_string(),
            target_key: "post_id".to_string(),
            access: AccessLevel::Explicit,
        },
    );
    relations.insert(
        "views".to_string(),
        RelationDef {
            target_table: "views".to_string(),
            key: "id".to_string(),
            target_key: "post_id".to_string(),
            access: AccessLevel::Private,
        },
    );

    let original = EntityDef {
        table_name: "posts".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        relations,
        ..Default::default()
    };
    let bytes = serialize_entity(&original).expect("序列化失败");
    let restored = deserialize_entity(&bytes).expect("反序列化失败");

    assert_eq!(
        restored.relations.len(),
        3,
        "3 个 relation 必须 roundtrip 成功"
    );
    assert_eq!(
        restored.relations["comments"].access,
        AccessLevel::Auto,
        "Auto access 必须保留"
    );
    assert_eq!(
        restored.relations["likes"].access,
        AccessLevel::Explicit,
        "Explicit access 必须保留"
    );
    assert_eq!(
        restored.relations["views"].access,
        AccessLevel::Private,
        "Private access 必须保留"
    );
}

// ---------------------------------------------------------------------------
// deserialize_entity 错误路径
// ---------------------------------------------------------------------------

#[test]
fn deserialize_entity_rejects_empty_bytes() {
    let result = deserialize_entity(&[]);

    assert!(result.is_err(), "空字节必须导致反序列化失败");
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("schema deserialization failed"),
        "错误消息必须包含 'schema deserialization failed'，实际: {}",
        err
    );
}

#[test]
fn deserialize_entity_rejects_corrupted_bytes() {
    // 制造损坏的字节数据（单个有效 field_count 但后面没有字段数据）
    let corrupted = vec![0xFF, 0x00, 0x01, 0xFF, 0xFF];

    let result = deserialize_entity(&corrupted);

    assert!(result.is_err(), "损坏字节必须导致反序列化失败");
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("schema deserialization failed"),
        "错误消息必须包含 'schema deserialization failed'，实际: {}",
        err
    );
}

#[test]
fn deserialize_entity_rejects_truncated_bytes() {
    // 先用有效数据序列化，然后截断
    let original = make_simple_entity();
    let bytes = serialize_entity(&original).expect("序列化失败");
    // 取前 3 个字节，确保不足以完整反序列化
    let truncated = &bytes[..3.min(bytes.len())];

    let result = deserialize_entity(truncated);

    assert!(result.is_err(), "截断字节必须导致反序列化失败");
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("schema deserialization failed"),
        "错误消息必须包含 'schema deserialization failed'，实际: {}",
        err
    );
}

// ---------------------------------------------------------------------------
// 序列化确定性
// ---------------------------------------------------------------------------

#[test]
fn serialize_entity_is_deterministic() {
    let def = make_simple_entity();

    let bytes1 = serialize_entity(&def).expect("第一次序列化失败");
    let bytes2 = serialize_entity(&def).expect("第二次序列化失败");

    assert_eq!(
        bytes1, bytes2,
        "同一 entity 两次序列化结果必须相同（确定性）"
    );
}
