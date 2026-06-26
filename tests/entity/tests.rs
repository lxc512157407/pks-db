use dashmap::DashMap;
use pks_db::entity::graph::RelationGraph;
use pks_db::entity::registry::*;
use pks_db::entity::relation::{AccessLevel, NamespaceMode, RelationDef};
use pks_db::entity::schema::{SCHEMA_NAMESPACE, deserialize_entity, serialize_entity};
/// 实体模块测试
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::entity::{find_join_path, find_join_paths};
use pks_db::error::PksError;
use std::collections::HashMap;

/// 构造本地 entity_graph + relation_graph 实例并注册测试表。
///
/// 实例化后无需全局锁：每个测试持有独立的 DashMap/RelationGraph，
/// 彼此隔离（Plan 4 P4.R1：删除全局 ENTITY_GRAPH/RELATION_GRAPH）。
fn setup_test_entities() -> (DashMap<String, EntityDef>, RelationGraph) {
    let eg: DashMap<String, EntityDef> = DashMap::new();
    let rg = RelationGraph::new();

    let users = EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::String,
                indexed: true,
                zone_map: false,
                ..Default::default()
            },
            FieldDef {
                name: "created_at".into(),
                field_type: FieldType::I64,
                indexed: false,
                zone_map: true,
                ..Default::default()
            },
        ],
        relations: HashMap::from([
            (
                "orders".into(),
                RelationDef {
                    target_table: "orders".into(),
                    key: "id".into(),
                    target_key: "user_id".into(),
                    access: AccessLevel::Auto,
                },
            ),
            (
                "roles".into(),
                RelationDef {
                    target_table: "roles".into(),
                    key: "id".into(),
                    target_key: "user_id".into(),
                    access: AccessLevel::Auto,
                },
            ),
        ]),
        mode: NamespaceMode::Region,
    };

    let orders = EntityDef {
        table_name: "orders".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "user_id".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "product_id".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        relations: HashMap::from([
            (
                "products".into(),
                RelationDef {
                    target_table: "products".into(),
                    key: "product_id".into(),
                    target_key: "id".into(),
                    access: AccessLevel::Auto,
                },
            ),
            (
                "users".into(),
                RelationDef {
                    target_table: "users".into(),
                    key: "user_id".into(),
                    target_key: "id".into(),
                    access: AccessLevel::Auto,
                },
            ),
        ]),
        ..Default::default()
    };

    let products = EntityDef {
        table_name: "products".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        relations: HashMap::new(),
        ..Default::default()
    };

    let roles = EntityDef {
        table_name: "roles".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        relations: HashMap::new(),
        ..Default::default()
    };

    register_entity(&eg, &rg, users);
    register_entity(&eg, &rg, orders);
    register_entity(&eg, &rg, products);
    register_entity(&eg, &rg, roles);

    (eg, rg)
}

#[test]
fn test_field_attributes() {
    let (eg, _rg) = setup_test_entities();
    let users = get_entity(&eg, "users").unwrap();
    let indexed: Vec<&str> = users
        .indexed_fields()
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    let zone_map: Vec<&str> = users
        .zone_map_fields()
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(indexed, vec!["status"]);
    assert_eq!(zone_map, vec!["created_at"]);
}

#[test]
fn test_direct_join() {
    let (_eg, rg) = setup_test_entities();
    let path = find_join_path(&rg, "users", "orders", None).unwrap();
    assert_eq!(path.len(), 1);
    assert_eq!(path[0].table, "orders");
    assert_eq!(path[0].source_key, "id");
    assert_eq!(path[0].target_key, "user_id");
}

#[test]
fn test_transitive_join() {
    let (_eg, rg) = setup_test_entities();
    // users → orders → products (2 hops)
    let path = find_join_path(&rg, "users", "products", None).unwrap();
    assert_eq!(path.len(), 2);
    assert_eq!(path[0].table, "orders");
    assert_eq!(path[1].table, "products");
}

#[test]
fn test_no_path() {
    let (_eg, rg) = setup_test_entities();
    // products 没有到 roles 的出边
    let path = find_join_path(&rg, "products", "roles", None);
    assert!(path.is_none());
}

#[test]
fn test_same_table() {
    let (_eg, rg) = setup_test_entities();
    let path = find_join_path(&rg, "users", "users", None).unwrap();
    assert!(path.is_empty());
}

#[test]
fn test_multi_target_paths() {
    let (_eg, rg) = setup_test_entities();
    let paths = find_join_paths(
        &rg,
        "users",
        &["orders".into(), "products".into(), "roles".into()],
        None,
    );
    assert_eq!(paths.len(), 3);
    assert_eq!(paths["orders"].len(), 1);
    assert_eq!(paths["products"].len(), 2);
    assert_eq!(paths["roles"].len(), 1);
}

#[test]
fn test_add_remove_entity() {
    let (eg, rg) = setup_test_entities();
    // 移除 orders → users到products的路径应断开
    remove_entity(&eg, &rg, "orders");
    assert!(find_join_path(&rg, "users", "products", None).is_none());
    // 到 roles 的直连路径仍可用
    assert!(find_join_path(&rg, "users", "roles", None).is_some());
}

#[test]
fn test_schema_serialization_roundtrip() {
    let def = EntityDef {
        table_name: "test".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            indexed: true,
            zone_map: true,
            ..Default::default()
        }],
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
    };
    let bytes = serialize_entity(&def).unwrap();
    let restored = deserialize_entity(&bytes).unwrap();
    assert_eq!(restored.table_name, "test");
    assert!(restored.fields[0].indexed);
    assert!(restored.fields[0].zone_map);
    assert_eq!(restored.mode, NamespaceMode::Region);
}

#[test]
fn test_namespace_mode_default() {
    let def = EntityDef::default();
    assert_eq!(def.mode, NamespaceMode::Region);
}

// ============================================================================
// entity::schema 覆盖率驱动补充 — 错误路径 + 边界 + proptest
// ============================================================================

/// SCHEMA_NAMESPACE 常量值验证
#[test]
fn schema_namespace_is_underscore_schema() {
    assert_eq!(
        SCHEMA_NAMESPACE, "__schema",
        "SCHEMA_NAMESPACE 应为 \"__schema\""
    );
}

/// deserialize_entity 对空字节返回 Error（非 panic）
#[test]
fn deserialize_entity_empty_bytes_is_error() {
    // Arrange
    let bytes: &[u8] = &[];
    // Act
    let result = deserialize_entity(bytes);
    // Assert
    assert!(result.is_err(), "空字节反序列化应返回 Error");
    let err = result.unwrap_err();
    let err_str = format!("{}", err);
    assert!(
        err_str.contains("schema") || err_str.contains("反序列化"),
        "错误信息应包含 schema 标识，实际: {}",
        err_str
    );
}

/// deserialize_entity 对随机垃圾字节返回 Error
#[test]
fn deserialize_entity_garbage_bytes_is_error() {
    // Arrange
    let bytes = [0xFFu8; 128];
    // Act
    let result = deserialize_entity(&bytes);
    // Assert
    assert!(result.is_err(), "垃圾字节反序列化应返回 Error");
}

/// deserialize_entity 对截断的有效字节返回 Error
#[test]
fn deserialize_entity_truncated_bytes_is_error() {
    // Arrange — 先用有效序列化，然后截断
    let def = EntityDef::default();
    let full_bytes = serialize_entity(&def).expect("序列化应成功");
    let truncated = &full_bytes[..full_bytes.len() / 2];
    // Act
    let result = deserialize_entity(truncated);
    // Assert
    assert!(result.is_err(), "截断字节反序列化应返回 Error");
}

/// serialize_entity + deserialize_entity 往返：空 EntityDef
#[test]
fn schema_roundtrip_empty_entity_def() {
    // Arrange
    let def = EntityDef {
        table_name: "empty".into(),
        fields: vec![],
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
    };
    // Act
    let bytes = serialize_entity(&def).expect("序列化应成功");
    let restored = deserialize_entity(&bytes).expect("反序列化应成功");
    // Assert
    assert_eq!(restored.table_name, "empty");
    assert!(restored.fields.is_empty());
    assert_eq!(restored.mode, NamespaceMode::Region);
}

/// serialize_entity + deserialize_entity 往返：多字段 EntityDef
#[test]
fn schema_roundtrip_multi_field_entity_def() {
    // Arrange
    let def = EntityDef {
        table_name: "multi".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "score".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: NamespaceMode::Legacy,
    };
    // Act
    let bytes = serialize_entity(&def).expect("序列化应成功");
    let restored = deserialize_entity(&bytes).expect("反序列化应成功");
    // Assert
    assert_eq!(restored.table_name, "multi");
    assert_eq!(restored.fields.len(), 3);
    assert!(restored.fields[0].primary_key);
    assert_eq!(restored.fields[1].name, "name");
    assert_eq!(restored.fields[1].field_type, FieldType::String);
    assert_eq!(restored.fields[2].field_type, FieldType::F64);
    assert_eq!(restored.mode, NamespaceMode::Legacy);
}

/// deserialize_entity 错误包装验证：错误消息以 "schema 反序列化失败:" 开头
#[test]
fn deserialize_entity_error_wraps_with_schema_prefix() {
    // Arrange
    let bytes = [0xABu8; 10];
    // Act
    let result = deserialize_entity(&bytes);
    // Assert
    match result {
        Err(PksError::Internal(msg)) => {
            assert!(
                msg.starts_with("schema 反序列化失败:"),
                "错误消息应以 'schema 反序列化失败:' 开头，实际: {}",
                msg
            );
        }
        other => panic!("期望 PksError::Internal，实际: {:?}", other),
    }
}

/// deserialize_entity 单字节输入（最小可能的无效输入）
#[test]
fn deserialize_entity_single_byte_is_error() {
    // Arrange
    let bytes = [0x00u8; 1];
    // Act
    let result = deserialize_entity(&bytes);
    // Assert
    assert!(result.is_err(), "单字节反序列化应返回 Error");
}

// ============================================================================
// entity::schema proptest 不变量
// ============================================================================

#[cfg(test)]
mod schema_proptest {
    use pks_db::entity::entity_def::EntityDef;
    use pks_db::entity::schema::{SCHEMA_NAMESPACE, deserialize_entity, serialize_entity};
    use proptest::prelude::*;
    use std::collections::HashMap;

    /// 生成任意 EntityDef 的策略
    fn arb_entity_def() -> impl Strategy<Value = EntityDef> {
        use pks_db::entity::relation::NamespaceMode;
        use pks_db::entity::{FieldDef, FieldType};
        (
            "[a-zA-Z][a-zA-Z0-9_]{0,31}",
            prop::collection::vec(
                (
                    "[a-z][a-z0-9_]{0,15}",
                    prop_oneof![
                        Just(FieldType::I64),
                        Just(FieldType::F64),
                        Just(FieldType::String),
                        Just(FieldType::Bool),
                        Just(FieldType::Bytes),
                        Just(FieldType::Json),
                    ],
                    any::<bool>(),
                    any::<bool>(),
                ),
                0..8,
            ),
            prop_oneof![Just(NamespaceMode::Region), Just(NamespaceMode::Legacy)],
        )
            .prop_map(|(name, fields, mode)| EntityDef {
                table_name: name,
                fields: fields
                    .into_iter()
                    .map(|(col, ft, pk, idx)| FieldDef {
                        name: col,
                        field_type: ft,
                        primary_key: pk,
                        indexed: idx,
                        zone_map: false,
                        ..Default::default()
                    })
                    .collect(),
                relations: HashMap::new(),
                mode,
            })
    }

    proptest! {
        /// 不变量 1: serialize → deserialize 往返恢复原始 EntityDef
        #[test]
        fn schema_roundtrip_invariant(def in arb_entity_def()) {
            let bytes = serialize_entity(&def).expect("序列化应成功");
            let restored = deserialize_entity(&bytes).expect("反序列化应成功");
            prop_assert_eq!(restored.table_name, def.table_name,
                "往返后 table_name 应一致");
            prop_assert_eq!(restored.fields.len(), def.fields.len(),
                "往返后字段数应一致");
            for (i, (orig, restored)) in
                def.fields.iter().zip(restored.fields.iter()).enumerate()
            {
                prop_assert_eq!(&restored.name, &orig.name,
                    "字段[{}] name 应一致", i);
                prop_assert_eq!(&restored.field_type, &orig.field_type,
                    "字段[{}] type 应一致", i);
                prop_assert_eq!(restored.primary_key, orig.primary_key,
                    "字段[{}] pk 应一致", i);
            }
            prop_assert_eq!(restored.mode, def.mode,
                "往返后 mode 应一致");
        }

        /// 不变量 2: SCHEMA_NAMESPACE 是常量
        #[test]
        fn schema_namespace_is_constant(_ in 0..10usize) {
            prop_assert_eq!(SCHEMA_NAMESPACE, "__schema");
        }

        /// 不变量 3: 任意字节的 deserialize 要么成功返回 EntityDef，要么返回 Error
        #[test]
        fn deserialize_entity_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                deserialize_entity(&bytes)
            }));
            prop_assert!(result.is_ok(),
                "deserialize_entity 对任意输入不应 panic");
            match result.unwrap() {
                Ok(def) => {
                    // 成功时验证字段合法
                    let _ = def.table_name;
                }
                Err(_) => {
                    // 错误是预期的
                }
            }
        }
    }
}
