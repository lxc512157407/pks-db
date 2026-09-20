/// 第7轮：Entity 实体定义测试
use dashmap::DashMap;
use pks_db::entity::graph::RelationGraph;
use pks_db::entity::{
    EntityDef, FieldDef, FieldType, clear_entities, get_entity, register_entity, remove_entity,
};

/// 构造本地 entity_graph + relation_graph 实例（Plan 4 P4.R1：实例隔离）。
fn setup() -> (DashMap<String, EntityDef>, RelationGraph) {
    let eg: DashMap<String, EntityDef> = DashMap::new();
    let rg = RelationGraph::new();
    (eg, rg)
}

#[test]
fn test_field_type_i64() {
    let f = FieldDef {
        name: "id".into(),
        field_type: FieldType::I64,
        primary_key: true,
        ..Default::default()
    };
    assert!(f.primary_key);
}

#[test]
fn test_field_type_string() {
    let f = FieldDef {
        name: "name".into(),
        field_type: FieldType::String,
        ..Default::default()
    };
    assert_eq!(f.field_type, FieldType::String);
}

#[test]
fn test_field_type_f64() {
    let f = FieldDef {
        name: "score".into(),
        field_type: FieldType::F64,
        ..Default::default()
    };
    assert_eq!(f.field_type, FieldType::F64);
}

#[test]
fn test_field_type_bool() {
    let f = FieldDef {
        name: "active".into(),
        field_type: FieldType::Bool,
        ..Default::default()
    };
    assert_eq!(f.field_type, FieldType::Bool);
}

#[test]
fn test_entity_def_fields() {
    let _g = setup();
    let e = EntityDef {
        table_name: "users".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    assert_eq!(e.table_name, "users");
    assert_eq!(e.fields.len(), 2);
}

#[test]
fn test_register_and_get() {
    let (eg, rg) = setup();
    let e = EntityDef {
        table_name: "test_t".into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    register_entity(&eg, &rg, e);
    assert!(get_entity(&eg, "test_t").is_some());
    assert_eq!(get_entity(&eg, "test_t").unwrap().table_name, "test_t");
}

#[test]
fn test_get_nonexistent() {
    let (eg, _rg) = setup();
    assert!(get_entity(&eg, "no_such").is_none());
}

#[test]
fn test_remove_entity() {
    let (eg, rg) = setup();
    let e = EntityDef {
        table_name: "temp".into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    register_entity(&eg, &rg, e);
    assert!(get_entity(&eg, "temp").is_some());
    remove_entity(&eg, &rg, "temp");
    assert!(get_entity(&eg, "temp").is_none());
}

#[test]
fn test_clear_entities() {
    let (eg, rg) = setup();
    for i in 0..5 {
        register_entity(
            &eg,
            &rg,
            EntityDef {
                table_name: format!("t_{}", i),
        cluster_by: None,
                fields: vec![FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
    }
    clear_entities(&eg, &rg);
    for i in 0..5 {
        assert!(get_entity(&eg, &format!("t_{}", i)).is_none());
    }
}

#[test]
fn test_indexed_field() {
    let (eg, rg) = setup();
    let e = EntityDef {
        table_name: "idx_test".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "email".into(),
                field_type: FieldType::String,
                indexed: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    register_entity(&eg, &rg, e);
    let r = get_entity(&eg, "idx_test").unwrap();
    assert!(r.fields[1].indexed);
    assert!(!r.fields[0].indexed);
}

#[test]
fn test_multi_field_entity() {
    let (eg, rg) = setup();
    register_entity(
        &eg,
        &rg,
        EntityDef {
            table_name: "complex".into(),
        cluster_by: None,
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "age".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "score".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
                FieldDef {
                    name: "active".into(),
                    field_type: FieldType::Bool,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    let r = get_entity(&eg, "complex").unwrap();
    assert_eq!(r.fields.len(), 5);
    assert!(r.fields[0].primary_key);
}

#[test]
fn test_register_overwrite() {
    let (eg, rg) = setup();
    register_entity(
        &eg,
        &rg,
        EntityDef {
            table_name: "overwrite".into(),
        cluster_by: None,
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    register_entity(
        &eg,
        &rg,
        EntityDef {
            table_name: "overwrite".into(),
        cluster_by: None,
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "extra".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    let r = get_entity(&eg, "overwrite").unwrap();
    assert_eq!(r.fields.len(), 2);
}

#[test]
fn test_field_default() {
    let f = FieldDef::default();
    assert_eq!(f.name, "");
    assert!(!f.primary_key);
    assert!(!f.indexed);
}

#[test]
fn test_entity_default() {
    let e = EntityDef::default();
    assert_eq!(e.table_name, "");
    assert!(e.fields.is_empty());
}
