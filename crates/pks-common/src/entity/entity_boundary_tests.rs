//! entity 模块边界值与异常值测试。
//!
//! 覆盖 7 个子模块的边界场景：空集合、单元素、首/末元素、自引用/循环关系、
//! 超界/不存在查询、重复注册、serde 往返、错误路径、Default/Clone/Debug trait。
//!
//! 与 entity_*_coverage_tests.rs 互补：后者覆盖 happy-path 覆盖率，
//! 本文件聚焦边界与异常分支。

use crate::PksError;
use crate::entity::*;
use dashmap::DashMap;
// rstest: parameterized tests (#[rstest] / #[case] attributes)
use rstest::rstest;
// proptest: property-based invariants (proptest! macro, prop::strategy, any)
use proptest::prelude::*;
use std::collections::HashMap;

// ===========================================================================
// Fixture helpers（避免重复构造，铁律 22）
// ===========================================================================

/// 创建空的 entity_graph + relation_graph 实例对。
fn empty_registry() -> (DashMap<String, EntityDef>, RelationGraph) {
    (DashMap::new(), RelationGraph::new())
}

/// 构造带主键 id 字段的最小实体。
fn entity_with_pk(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.to_string(),
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// 构造多字段实体：首元素为 id（主键），末元素为 created_at（zone_map），
/// 中间含 status（indexed/embed）、secret（hidden）、phone（sensitive）。
fn entity_with_all_attributes(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "status".to_string(),
                field_type: FieldType::String,
                indexed: true,
                embed: true,
                max_length: None,
                ..Default::default()
            },
            FieldDef {
                name: "secret".to_string(),
                field_type: FieldType::String,
                hidden: true,
                ..Default::default()
            },
            FieldDef {
                name: "phone".to_string(),
                field_type: FieldType::String,
                sensitive: true,
                ..Default::default()
            },
            FieldDef {
                name: "created_at".to_string(),
                field_type: FieldType::I64,
                zone_map: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 构造带一条出边到 target 的实体。
fn entity_with_relation(name: &str, target: &str) -> EntityDef {
    let mut relations = HashMap::new();
    relations.insert(
        target.to_string(),
        RelationDef {
            target_table: target.to_string(),
            key: "id".to_string(),
            target_key: format!("{}_id", name),
            access: AccessLevel::Auto,
        },
    );
    EntityDef {
        table_name: name.to_string(),
        relations,
        ..Default::default()
    }
}

// ===========================================================================
// EntityDef 边界
// ===========================================================================

/// 空字段实体（0 字段）的主键查询应返回 None。
#[test]
fn entity_def_primary_key_returns_none_when_no_fields() {
    let def = EntityDef::default();

    assert!(def.primary_key().is_none(), "零字段实体不应有主键");
}

/// 仅含一个主键字段时，primary_key 应精确命中该字段。
#[test]
fn entity_def_primary_key_finds_single_field() {
    let def = entity_with_pk("orders");

    let pk = def.primary_key().expect("单主键实体应返回主键");

    assert_eq!(pk.name, "id");
    assert!(pk.primary_key);
}

/// 多字段实体中仅末元素标记为主键时，primary_key 应精确命中末元素。
#[test]
fn entity_def_primary_key_finds_last_field() {
    let def = EntityDef {
        table_name: "items".to_string(),
        fields: vec![
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                ..Default::default()
            },
            FieldDef {
                name: "sku".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                ..Default::default()
            },
            FieldDef {
                name: "uid".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let pk = def.primary_key().expect("末元素主键应可找到");

    assert_eq!(pk.name, "uid");
}

/// 空字段实体查任意字段名都应返回 None。
#[test]
fn entity_def_find_field_returns_none_for_empty_fields() {
    let def = EntityDef::default();

    assert!(def.find_field("anything").is_none());
}

/// 查询不存在的字段名应返回 None。
#[test]
fn entity_def_find_field_returns_none_for_unknown_name() {
    let def = entity_with_pk("t");

    assert!(def.find_field("ghost").is_none());
}

/// find_field 应命中多字段集合的首元素。
#[test]
fn entity_def_find_field_matches_first_element() {
    let def = entity_with_all_attributes("t");

    let first = def.find_field("id").expect("首元素应可找到");

    assert_eq!(first.name, "id");
}

/// find_field 应命中多字段集合的末元素。
#[test]
fn entity_def_find_field_matches_last_element() {
    let def = entity_with_all_attributes("t");

    let last = def.find_field("created_at").expect("末元素应可找到");

    assert_eq!(last.name, "created_at");
    assert!(last.zone_map);
}

/// 没有任何 indexed 标记时，indexed_fields 返回空集合。
#[test]
fn entity_def_indexed_fields_empty_when_none_marked() {
    let def = entity_with_pk("t");

    assert!(def.indexed_fields().is_empty(), "无 indexed 字段应返回空");
}

/// indexed_fields 应只返回标记为 indexed 的字段。
#[test]
fn entity_def_indexed_fields_returns_only_marked() {
    let def = entity_with_all_attributes("t");

    let indexed = def.indexed_fields();

    assert_eq!(indexed.len(), 1);
    assert_eq!(indexed[0].name, "status");
}

/// zone_map_fields 与 embed_fields 应分别只返回对应标记字段。
#[test]
fn entity_def_zone_map_and_embed_filters() {
    let def = entity_with_all_attributes("t");

    let zm = def.zone_map_fields();
    let em = def.embed_fields();

    assert_eq!(zm.len(), 1, "zone_map 应只含 created_at");
    assert_eq!(zm[0].name, "created_at");
    assert_eq!(em.len(), 1, "embed 应只含 status");
    assert_eq!(em[0].name, "status");
}

/// 默认实体（无 hidden/sensitive 字段）应返回空集合。
#[test]
fn entity_def_hidden_sensitive_empty_by_default() {
    let def = entity_with_pk("t");

    assert!(def.hidden_field_names().is_empty());
    assert!(def.sensitive_field_names().is_empty());
}

/// hidden_field_names 与 sensitive_field_names 应收集对应标记字段。
#[test]
fn entity_def_hidden_sensitive_collects_marked() {
    let def = entity_with_all_attributes("t");

    let hidden = def.hidden_field_names();
    let sensitive = def.sensitive_field_names();

    assert_eq!(hidden.len(), 1);
    assert!(hidden.contains("secret"));
    assert_eq!(sensitive.len(), 1);
    assert!(sensitive.contains("phone"));
}

/// validate_fields 传入空切片应始终成功。
#[test]
fn entity_def_validate_fields_succeeds_for_empty_slice() {
    let def = entity_with_pk("t");

    let result = def.validate_fields(&[]);

    assert!(result.is_ok(), "空字段列表应校验通过");
}

/// validate_fields 传入全部存在的字段名应成功。
#[test]
fn entity_def_validate_fields_succeeds_for_existing_fields() {
    let def = entity_with_all_attributes("t");

    let result = def.validate_fields(&["id".to_string(), "status".to_string()]);

    assert!(result.is_ok(), "已存在字段应校验通过");
}

/// validate_fields 传入未知字段应返回 FieldNotFound 错误，且名称精确。
#[test]
fn entity_def_validate_fields_errors_on_unknown_field() {
    let def = entity_with_pk("t");

    let result = def.validate_fields(&["id".to_string(), "ghost".to_string()]);

    match result {
        Err(PksError::FieldNotFound(name)) => assert_eq!(name, "ghost"),
        Ok(()) => panic!("未知字段应返回错误"),
        Err(other) => panic!("应为 FieldNotFound，实际: {:?}", other),
    }
}

/// EntityDef::default 应产生空表名 + Region 模式。
#[test]
fn entity_def_default_has_empty_table_and_region_mode() {
    let def = EntityDef::default();

    assert!(def.table_name.is_empty());
    assert!(def.fields.is_empty());
    assert!(def.relations.is_empty());
    assert_eq!(def.mode, NamespaceMode::Region);
}

// ===========================================================================
// FieldDef / FieldType 边界
// ===========================================================================

/// FieldDef::default 应为空名 + String 类型 + 全布尔位 false。
#[test]
fn field_def_default_has_empty_name_and_string_type() {
    let f = FieldDef::default();

    assert!(f.name.is_empty());
    assert_eq!(f.field_type, FieldType::String);
    assert!(!f.primary_key);
    assert!(f.nullable, "默认应允许 NULL");
    assert!(!f.sensitive);
    assert!(!f.hidden);
    assert!(!f.indexed);
    assert!(!f.zone_map);
    assert!(!f.embed);
    assert!(f.default.is_none());
}

/// FieldType 各变体应满足 PartialEq 区分。
#[test]
fn field_type_equality_distinguishes_variants() {
    assert_eq!(FieldType::I64, FieldType::I64);
    assert_ne!(FieldType::I64, FieldType::F64);
    assert_ne!(FieldType::String, FieldType::Bytes);
    assert_ne!(FieldType::Bool, FieldType::Json);
}

/// FieldType 各变体经 serde_json 往返应保持一致（含 rename_all 小写标签）。
///
/// rstest 参数化：6 个变体独立成例，失败时精确定位到具体变体（铁律 22）。
#[rstest]
#[case(FieldType::I64, "\"i64\"")]
#[case(FieldType::F64, "\"f64\"")]
#[case(FieldType::String, "\"string\"")]
#[case(FieldType::Bool, "\"bool\"")]
#[case(FieldType::Bytes, "\"bytes\"")]
#[case(FieldType::Json, "\"json\"")]
fn field_type_serde_roundtrip_each_variant(
    #[case] variant: FieldType,
    #[case] expected_json: &str,
) {
    let json = serde_json::to_string(&variant).expect("序列化失败");

    assert_eq!(json, expected_json, "rename_all=lowercase 标签不匹配");

    let back: FieldType = serde_json::from_str(&json).expect("反序列化失败");

    assert_eq!(back, variant, "往返后变体应保持一致");
}

/// 空字符串字段名应可正常 serde 往返。
#[test]
fn field_def_empty_name_serde_roundtrip() {
    let f = FieldDef {
        name: String::new(),
        field_type: FieldType::Bytes,
        ..Default::default()
    };

    let json = serde_json::to_string(&f).expect("序列化失败");
    let back: FieldDef = serde_json::from_str(&json).expect("反序列化失败");

    assert!(back.name.is_empty());
    assert_eq!(back.field_type, FieldType::Bytes);
}

/// 超长字段名（10_000 字符）应可正常 serde 往返。
#[test]
fn field_def_very_long_name_serde_roundtrip() {
    let long_name = "x".repeat(10_000);
    let f = FieldDef {
        name: long_name.clone(),
        field_type: FieldType::String,
        ..Default::default()
    };

    let json = serde_json::to_string(&f).expect("序列化失败");
    let back: FieldDef = serde_json::from_str(&json).expect("反序列化失败");

    assert_eq!(back.name.len(), 10_000);
    assert_eq!(back.name, long_name);
}

// ===========================================================================
// Relation / AccessLevel / NamespaceMode 边界
// ===========================================================================

/// 自引用关系（target_table == 自身表名）应可构造且 serde 往返一致。
#[test]
fn relation_def_self_reference_serde_roundtrip() {
    let r = RelationDef {
        target_table: "self_ref".to_string(),
        key: "id".to_string(),
        target_key: "parent_id".to_string(),
        access: AccessLevel::Explicit,
    };

    let json = serde_json::to_string(&r).expect("序列化失败");
    let back: RelationDef = serde_json::from_str(&json).expect("反序列化失败");

    assert_eq!(back.target_table, "self_ref");
    assert_eq!(back.key, "id");
    assert_eq!(back.target_key, "parent_id");
    assert_eq!(back.access, AccessLevel::Explicit);
}

/// 全空字符串的 RelationDef 应可 serde 往返。
#[test]
fn relation_def_empty_strings_serde_roundtrip() {
    let r = RelationDef {
        target_table: String::new(),
        key: String::new(),
        target_key: String::new(),
        access: AccessLevel::Auto,
    };

    let json = serde_json::to_string(&r).expect("序列化失败");
    let back: RelationDef = serde_json::from_str(&json).expect("反序列化失败");

    assert!(back.target_table.is_empty());
    assert!(back.key.is_empty());
}

/// AccessLevel 各变体经 serde_json 往返应一致（rename_all 小写）。
///
/// rstest 参数化：3 个变体独立成例（铁律 22）。
#[rstest]
#[case(AccessLevel::Auto, "\"auto\"")]
#[case(AccessLevel::Explicit, "\"explicit\"")]
#[case(AccessLevel::Private, "\"private\"")]
fn access_level_serde_roundtrip_each_variant(
    #[case] variant: AccessLevel,
    #[case] expected_json: &str,
) {
    let json = serde_json::to_string(&variant).expect("序列化失败");

    assert_eq!(json, expected_json);

    let back: AccessLevel = serde_json::from_str(&json).expect("反序列化失败");

    assert_eq!(back, variant);
}

/// NamespaceMode 默认值应为 Region，且 Legacy 可显式构造。
#[test]
fn namespace_mode_default_is_region() {
    assert_eq!(NamespaceMode::default(), NamespaceMode::Region);
    assert_ne!(NamespaceMode::Region, NamespaceMode::Legacy);

    let json = serde_json::to_string(&NamespaceMode::Legacy).expect("序列化失败");

    assert_eq!(json, "\"legacy\"");
}

// ===========================================================================
// Registry 边界（空 registry / 重复注册 / 不存在查询）
// ===========================================================================

/// 空 registry 的 list_entities 应返回空 Vec。
#[test]
fn registry_list_entities_empty_returns_empty_vec() {
    let (eg, _rg) = empty_registry();

    let names = list_entities(&eg);

    assert!(names.is_empty(), "空 registry 应返回空列表");
}

/// 空 registry 中查询任意表名应返回 None。
#[test]
fn registry_get_entity_miss_on_empty_returns_none() {
    let (eg, _rg) = empty_registry();

    assert!(get_entity(&eg, "nope").is_none());
}

/// 注册后查询应命中，且内容与注册的一致。
#[test]
fn registry_register_then_get_hits() {
    let (eg, rg) = empty_registry();
    register_entity(&eg, &rg, entity_with_pk("users"));

    let got = get_entity(&eg, "users").expect("注册后应可查询");

    assert_eq!(got.table_name, "users");
    assert_eq!(got.fields.len(), 1);
}

/// 重复注册同名表应覆盖旧定义（无 panic）。
#[test]
fn registry_duplicate_registration_overwrites() {
    let (eg, rg) = empty_registry();
    register_entity(&eg, &rg, entity_with_pk("users"));

    // 用不同字段数重新注册
    register_entity(&eg, &rg, entity_with_all_attributes("users"));

    let got = get_entity(&eg, "users").expect("覆盖后仍应可查询");

    assert_eq!(got.fields.len(), 5, "重复注册应覆盖为最新定义（5 字段）");
}

/// 对不存在的表执行 remove_entity 应为无操作（不 panic）。
#[test]
fn registry_remove_entity_nonexistent_is_noop() {
    let (eg, rg) = empty_registry();

    // 不应 panic
    remove_entity(&eg, &rg, "ghost");

    assert!(list_entities(&eg).is_empty());
}

/// 对空 registry 执行 clear_entities 应为无操作（不 panic）。
#[test]
fn registry_clear_entities_on_empty_is_noop() {
    let (eg, rg) = empty_registry();

    clear_entities(&eg, &rg);

    assert!(list_entities(&eg).is_empty());
}

/// 注册多个实体后 list_entities 应包含全部表名。
#[test]
fn registry_list_entities_after_multiple_registers() {
    let (eg, rg) = empty_registry();
    register_entity(&eg, &rg, entity_with_pk("a"));
    register_entity(&eg, &rg, entity_with_pk("b"));
    register_entity(&eg, &rg, entity_with_pk("c"));

    let mut names = list_entities(&eg);
    names.sort();

    assert_eq!(
        names,
        vec!["a".to_string(), "b".to_string(), "c".to_string()]
    );
}

/// remove_entity 应同时从 registry 和 relation_graph 中移除。
#[test]
fn registry_remove_clears_relation_edges() {
    let (eg, rg) = empty_registry();
    register_entity(&eg, &rg, entity_with_relation("orders", "users"));
    register_entity(&eg, &rg, entity_with_pk("users"));

    // 移除前：orders → users 路径可达
    assert!(find_join_path(&rg, "orders", "users", None).is_some());

    remove_entity(&eg, &rg, "orders");

    // 移除后：从 orders 出发的路径应不存在
    assert!(
        find_join_path(&rg, "orders", "users", None).is_none(),
        "移除 orders 后不应再有 orders→users 路径"
    );
}

// ===========================================================================
// Graph 边界（空图 / 自环 / 循环 / 不存在节点）
// ===========================================================================

/// source == target 时 find_join_path 应返回空路径（零跳），无需图中有边。
#[test]
fn graph_find_join_path_same_source_target_returns_empty() {
    let rg = RelationGraph::new();

    let path = find_join_path(&rg, "x", "x", None);

    // JoinHop does not derive PartialEq, so compare via is_some + is_empty
    // instead of assert_eq!(path, Some(vec![])).
    assert!(
        path.is_some(),
        "same-table JOIN must return Some (zero-hop)"
    );
    assert!(
        path.as_ref().expect("path is Some").is_empty(),
        "same-table JOIN must return an empty path"
    );
}

/// 空图中两不同表应返回 None（不可达）。
#[test]
fn graph_find_join_path_empty_graph_returns_none() {
    let rg = RelationGraph::new();

    assert!(find_join_path(&rg, "a", "b", None).is_none());
}

/// 不可达的目标表应返回 None。
#[test]
fn graph_find_join_path_unreachable_returns_none() {
    let rg = RelationGraph::new();
    rg.load_entity(&entity_with_relation("a", "b"));
    rg.load_entity(&entity_with_pk("c")); // c 无任何出边

    assert!(
        find_join_path(&rg, "a", "c", None).is_none(),
        "a→c 无路径应返回 None"
    );
}

/// 自引用边（A→A）注册不应 panic，且 find_join_path(A,A) 返回空路径。
#[test]
fn graph_self_loop_registration_no_panic() {
    let rg = RelationGraph::new();
    rg.load_entity(&entity_with_relation("recursive", "recursive"));

    let path = find_join_path(&rg, "recursive", "recursive", None);

    // JoinHop does not derive PartialEq, so compare via is_some + is_empty
    // instead of assert_eq!(path, Some(vec![])).
    assert!(
        path.is_some(),
        "self-loop same-table query must return Some"
    );
    assert!(
        path.as_ref().expect("path is Some").is_empty(),
        "self-loop same-table query must return an empty path"
    );
}

/// 循环关系（A→B, B→A）的路径搜索应正常终止，不无限循环。
#[test]
fn graph_circular_relation_terminates() {
    let rg = RelationGraph::new();
    rg.load_entity(&entity_with_relation("a", "b"));
    rg.load_entity(&entity_with_relation("b", "a"));

    let path = find_join_path(&rg, "a", "b", None);

    let hops = path.expect("a→b 应有直接路径");
    assert_eq!(hops.len(), 1, "循环关系中最短路径应为 1 跳");
    assert_eq!(hops[0].table, "b");
}

/// 多跳传递路径（A→B→C）应正确找到。
#[test]
fn graph_transitive_multi_hop_path() {
    let rg = RelationGraph::new();
    rg.load_entity(&entity_with_relation("a", "b"));
    rg.load_entity(&entity_with_relation("b", "c"));
    rg.load_entity(&entity_with_pk("c"));

    let path = find_join_path(&rg, "a", "c", None);

    let hops = path.expect("a→c 应经 b 中转");
    assert_eq!(hops.len(), 2, "传递路径应为 2 跳");
    assert_eq!(hops[0].table, "b");
    assert_eq!(hops[1].table, "c");
}

/// find_join_paths 传入空 targets 应返回空 map。
#[test]
fn graph_find_join_paths_empty_targets_returns_empty_map() {
    let rg = RelationGraph::new();

    let result = find_join_paths(&rg, "a", &[], None);

    assert!(result.is_empty());
}

/// find_join_paths 中 target == source 的目标应被跳过（不出现在结果中）。
#[test]
fn graph_find_join_paths_target_equals_source_skipped() {
    let rg = RelationGraph::new();
    rg.load_entity(&entity_with_relation("a", "b"));

    let targets = vec!["a".to_string(), "b".to_string()];
    let result = find_join_paths(&rg, "a", &targets, None);

    assert!(!result.contains_key("a"), "source 自身不应出现在结果中");
    assert!(result.contains_key("b"), "b 应出现在结果中");
}

// ===========================================================================
// Schema 序列化往返与错误路径
// ===========================================================================

/// SCHEMA_NAMESPACE 常量应为 "__schema"。
#[test]
fn schema_namespace_constant_value() {
    assert_eq!(SCHEMA_NAMESPACE, "__schema");
}

/// 空 EntityDef（全默认）经 serialize→deserialize 应保持一致。
#[test]
fn schema_roundtrip_empty_entity_def() {
    let def = EntityDef::default();

    let bytes = serialize_entity(&def).expect("空实体序列化应成功");
    let back = deserialize_entity(&bytes).expect("空实体反序列化应成功");

    assert_eq!(back.table_name, def.table_name);
    assert!(back.fields.is_empty());
    assert_eq!(back.mode, NamespaceMode::Region);
}

/// 含多字段+关系的完整 EntityDef 经 serialize→deserialize 应保持一致。
#[test]
fn schema_roundtrip_full_entity_def() {
    let def = entity_with_all_attributes("orders");
    let bytes = serialize_entity(&def).expect("完整实体序列化应成功");
    let back = deserialize_entity(&bytes).expect("完整实体反序列化应成功");

    assert_eq!(back.table_name, "orders");
    assert_eq!(back.fields.len(), 5);
    assert_eq!(back.fields[0].name, "id");
    assert_eq!(back.fields[0].field_type, FieldType::I64);
    assert!(back.fields[0].primary_key);
    assert_eq!(back.fields[4].name, "created_at");
    assert!(back.fields[4].zone_map);
}

/// deserialize_entity 传入空字节应返回错误且消息含根因提示。
#[test]
fn schema_deserialize_empty_bytes_errors() {
    let result = deserialize_entity(&[]);

    let err = result.expect_err("空字节应反序列化失败");
    let msg = err.to_string();

    assert!(
        // OrphanResurrection：错误文案已按 i18n 政策英文化
        msg.contains("schema deserialization failed"),
        "错误消息应包含根因提示，实际: {}",
        msg
    );
}

/// deserialize_entity 传入损坏字节应返回错误。
#[test]
fn schema_deserialize_corrupted_bytes_errors() {
    let corrupted = [0xFFu8, 0x00, 0xDE, 0xAD, 0xBE, 0xEF];
    let result = deserialize_entity(&corrupted);

    assert!(result.is_err(), "损坏字节应反序列化失败而非 panic");
}

// ===========================================================================
// Trait 行为：Clone / Debug / Default
// ===========================================================================

/// EntityDef::clone 应深拷贝所有字段。
#[test]
fn entity_def_clone_preserves_all_fields() {
    let original = entity_with_all_attributes("clone_src");

    let cloned = original.clone();

    assert_eq!(cloned.table_name, original.table_name);
    assert_eq!(cloned.fields.len(), original.fields.len());
    assert_eq!(cloned.fields[0].name, original.fields[0].name);
    assert_eq!(cloned.mode, original.mode);
}

/// EntityDef 的 Debug 格式化输出应包含表名（开发可见）。
#[test]
fn entity_def_debug_format_contains_table_name() {
    let def = entity_with_pk("debuggable");

    let debug = format!("{:?}", def);

    assert!(
        debug.contains("debuggable"),
        "Debug 输出应包含表名，实际: {}",
        debug
    );
    assert!(debug.contains("EntityDef"));
}

/// FieldDef 的 Debug 输出应包含字段名与类型。
#[test]
fn field_def_debug_format_contains_name_and_type() {
    let f = FieldDef {
        name: "amount".to_string(),
        field_type: FieldType::F64,
        ..Default::default()
    };

    let debug = format!("{:?}", f);

    assert!(debug.contains("amount"));
    assert!(debug.contains("F64"));
}

/// RelationGraph::default 应产生空邻接表。
#[test]
fn relation_graph_default_is_empty() {
    let rg = RelationGraph::default();

    // 空图：任意两不同表均不可达
    assert!(find_join_path(&rg, "x", "y", None).is_none());
}

/// RelationEdge 与 JoinHop 的 Clone 应产生独立副本。
#[test]
fn relation_edge_and_join_hop_clone_independent() {
    let edge = RelationEdge {
        target_table: "t".to_string(),
        source_key: "sk".to_string(),
        target_key: "tk".to_string(),
    };
    let hop = JoinHop {
        table: "t".to_string(),
        source_key: "sk".to_string(),
        target_key: "tk".to_string(),
    };

    let edge2 = edge.clone();
    let hop2 = hop.clone();

    assert_eq!(edge2.target_table, edge.target_table);
    assert_eq!(hop2.table, hop.table);
}

// ===========================================================================
// proptest 不变量（铁律 29 阶段 2 步骤 C，≥3 个属性测试）
// ===========================================================================

proptest! {
    /// 不变量 1（Roundtrip）：任意合法表名的 EntityDef 经 postcard 序列化→反序列化后，
    /// table_name 必须逐字符保持不变（schema 自存储一致性）。
    #[test]
    fn prop_schema_roundtrip_preserves_table_name(name in "[a-z_]{1,20}") {
        let def = EntityDef {
            table_name: name.clone(),
            ..Default::default()
        };

        let bytes = serialize_entity(&def).expect("合法 EntityDef 序列化必成功");
        let back = deserialize_entity(&bytes).expect("合法字节反序列化必成功");

        prop_assert_eq!(back.table_name, name);
        prop_assert!(back.fields.is_empty(), "零字段实体往返后应仍为零字段");
        prop_assert_eq!(back.mode, NamespaceMode::Region, "默认 mode 应为 Region");
    }

    /// 不变量 2（Roundtrip）：任意 FieldType 变体经 serde_json 序列化→反序列化后，
    /// 变体必须保持一致（serde rename_all=lowercase 编码稳定性）。
    #[test]
    fn prop_field_type_serde_roundtrip(
        variant in proptest::sample::select(vec![
            FieldType::I64,
            FieldType::F64,
            FieldType::String,
            FieldType::Bool,
            FieldType::Bytes,
            FieldType::Json,
        ])
    ) {
        let json = serde_json::to_string(&variant).expect("序列化失败");
        let back: FieldType = serde_json::from_str(&json).expect("反序列化失败");

        prop_assert_eq!(back, variant, "FieldType 往返必须保持变体一致");
    }

    /// 不变量 3（Identity/代数律）：对任意 source 表名，无论图中是否存在该节点，
    /// find_join_path(source, source) 必须返回 Some(空路径)。
    /// 这是 BFS 的恒等律：同表 JOIN 零跳。
    #[test]
    fn prop_find_join_path_self_target_returns_empty_path(source in "[a-z_]{1,10}") {
        let rg = RelationGraph::new();

        let path = find_join_path(&rg, &source, &source, None);

        prop_assert!(path.is_some(), "source==target 必须返回 Some（零跳恒等）");
        prop_assert!(
            path.as_ref().unwrap().is_empty(),
            "source==target 必须返回空路径（零跳）"
        );
    }

    /// 不变量 4（Never-panic）：deserialize_entity 对任意字节输入绝不 panic，
    /// 只返回 Ok 或 Err（解析器健壮性，铁律 29 阶段 4 模糊测试前置）。
    #[test]
    fn prop_deserialize_entity_never_panics(
        bytes in prop::collection::vec(any::<u8>(), 0..64)
    ) {
        let result = std::panic::catch_unwind(|| deserialize_entity(&bytes));

        prop_assert!(result.is_ok(), "deserialize_entity 绝不应 panic");
        // 返回 Ok 或 Err 均合法，关键是不 panic
    }
}

// ===========================================================================
// Plan41 R8 补测：relation_graph 注册序无关 / remove_table 反向边清除 / via 消歧
// ===========================================================================

/// 注册序无关性：被指向表先注册、指向方后注册，反向边不被正向空边覆盖
/// （register_entity 全量重建修复的注册序依赖 bug——prop_register_preserves_
/// structure 场景的定向复现）。
#[test]
fn graph_reverse_edge_survives_late_registration() {
    let (eg, rg) = empty_registry();
    // users 先注册（无 relations）——此时 orders 尚未注册，users 无反向边
    registry::register_entity(&eg, &rg, entity_with_pk("users"));
    // orders 后注册（指向 users）
    registry::register_entity(&eg, &rg, entity_with_relation("orders", "users"));

    // 旧实现：users 先注册时邻接空，orders 注册写反向边靠 rebuild——若实现
    // 回退为直接覆盖，users 的反向边会在自身注册时丢失。验证双向均可达：
    assert!(
        find_join_path(&rg, "orders", "users", None).is_some(),
        "正向 orders→users 可达"
    );
    assert!(
        find_join_path(&rg, "users", "orders", None).is_some(),
        "反向 users→orders 可达（§3.3 反向边推断，注册序无关）"
    );
}

/// remove_table 后反向边清除：删除指向方（orders）后，被指向方（users）
/// 邻接里的反向边必须随事实源消失（relations_raw 全量重建语义）。
#[test]
fn graph_remove_table_clears_reverse_edges_from_survivors() {
    let (eg, rg) = empty_registry();
    registry::register_entity(&eg, &rg, entity_with_pk("users"));
    registry::register_entity(&eg, &rg, entity_with_relation("orders", "users"));
    assert!(find_join_path(&rg, "users", "orders", None).is_some());

    registry::remove_entity(&eg, &rg, "orders");

    assert!(
        find_join_path(&rg, "users", "orders", None).is_none(),
        "删除 orders 后 users 的反向边（users→orders）必须清除"
    );
    // 幂等：再删一次不 panic
    registry::remove_entity(&eg, &rg, "orders");
}

/// via 消歧：多路径可达时 via 指定 key 优先；via 不匹配时 fallback 仍返回
/// 可达路径（classify_path 的 preferred 分流 + 出队兜底——注释点名的 Bug 修复路径）。
#[test]
fn graph_via_disambiguation_prefers_matching_key_and_falls_back() {
    // orders 以不同 key 双连 users：id→users.id 与 code→users.code
    let mut relations = HashMap::new();
    relations.insert(
        "by_id".to_string(),
        RelationDef {
            target_table: "users".to_string(),
            key: "id".to_string(),
            target_key: "uid".to_string(),
            access: AccessLevel::Auto,
        },
    );
    relations.insert(
        "by_code".to_string(),
        RelationDef {
            target_table: "users".to_string(),
            key: "code".to_string(),
            target_key: "ucode".to_string(),
            access: AccessLevel::Auto,
        },
    );
    let (eg, rg) = empty_registry();
    registry::register_entity(
        &eg,
        &rg,
        EntityDef {
            table_name: "orders".to_string(),
            relations,
            ..Default::default()
        },
    );
    registry::register_entity(&eg, &rg, entity_with_pk("users"));

    // via 匹配 code：路径首跳 source_key 应为 code
    let mut via = HashMap::new();
    via.insert("orders".to_string(), "code".to_string());
    let path = find_join_path(&rg, "orders", "users", Some(&via)).expect("via 匹配路径可达");
    assert_eq!(path[0].source_key, "code", "via 指定 code 时优先 by_code 边");
    assert_eq!(path[0].target_key, "ucode");

    // via 不存在的 key：fallback 兜底仍返回可达路径（不丢弃）
    let mut via_bad = HashMap::new();
    via_bad.insert("orders".to_string(), "nonexistent_key".to_string());
    let path = find_join_path(&rg, "orders", "users", Some(&via_bad))
        .expect("via 不匹配时 fallback 仍可达");
    assert_eq!(path.len(), 1, "fallback 单跳路径");
}
