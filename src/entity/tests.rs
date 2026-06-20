/// 实体模块测试
#[cfg(test)]
#[allow(clippy::module_inception)]
mod tests {
    use crate::entity::entity_def::EntityDef;
    use crate::entity::field::{FieldDef, FieldType};
    use crate::entity::graph::{find_join_path, find_join_paths, RelationGraph};
    use crate::entity::registry::*;
    use crate::entity::relation::{AccessLevel, NamespaceMode, RelationDef};
    use crate::entity::schema::{deserialize_entity, serialize_entity};
    use dashmap::DashMap;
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
        // 移除 orders → users 到 products 的路径应断开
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
}
