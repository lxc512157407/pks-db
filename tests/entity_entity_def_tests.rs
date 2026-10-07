/// entity/entity_def.rs 覆盖率驱动测试
/// 测试目标：
/// - EntityDef::default() 默认值
/// - 所有 7 个查询方法（primary_key/find_field/indexed_fields/zone_map_fields/embed_fields/hidden_field_names/sensitive_field_names）
/// - validate_fields 正常/错误路径
use pks_db::entity::entity_def::EntityDef;
use pks_db::entity::field::{FieldDef, FieldType};
use pks_db::entity::relation::NamespaceMode;
use std::collections::HashSet;

// ---------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------

fn make_field(name: &str, field_type: FieldType, pk: bool) -> FieldDef {
    FieldDef {
        name: name.to_string(),
        field_type,
        primary_key: pk,
        nullable: false,
        ..Default::default()
    }
}

fn make_entity() -> EntityDef {
    EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![
            make_field("id", FieldType::I64, true),
            make_field("name", FieldType::String, false),
            make_field("email", FieldType::String, false),
        ],
        relations: std::collections::HashMap::new(),
        mode: NamespaceMode::Region,
        checks: std::collections::HashMap::new(),
    foreign_keys: std::collections::HashMap::new(),
    indexes: std::collections::HashMap::new(),
}
}

// ---------------------------------------------------------------------------
// Default
// ---------------------------------------------------------------------------

#[test]
fn default_entitydef_has_empty_table_name() {
    let def = EntityDef::default();

    assert_eq!(def.table_name, "", "default table_name 应为空字符串");
}

#[test]
fn default_entitydef_has_empty_fields() {
    let def = EntityDef::default();

    assert!(def.fields.is_empty(), "default fields 应为空 Vec");
}

#[test]
fn default_entitydef_has_empty_relations() {
    let def = EntityDef::default();

    assert!(def.relations.is_empty(), "default relations 应为空 HashMap");
}

#[test]
fn default_entitydef_mode_is_region() {
    let def = EntityDef::default();

    assert_eq!(def.mode, NamespaceMode::Region, "default mode 应为 Region");
}

// ---------------------------------------------------------------------------
// primary_key()
// ---------------------------------------------------------------------------

#[test]
fn primary_key_returns_none_when_no_fields() {
    let def = EntityDef::default();

    let pk = def.primary_key();

    assert!(pk.is_none(), "无字段时 primary_key 应返回 None");
}

#[test]
fn primary_key_returns_none_when_no_primary_key() {
    let def = EntityDef {
        fields: vec![
            make_field("a", FieldType::I64, false),
            make_field("b", FieldType::String, false),
        ],
        ..Default::default()
    };

    let pk = def.primary_key();

    assert!(pk.is_none(), "无 primary_key=true 字段时应返回 None");
}

#[test]
fn primary_key_returns_first_primary_key_field() {
    let def = make_entity();

    let pk = def.primary_key().expect("应找到主键");

    assert_eq!(pk.name, "id", "应返回第一个 primary_key=true 的字段");
}

#[test]
fn primary_key_returns_first_of_multiple() {
    let def = EntityDef {
        fields: vec![
            make_field("pk1", FieldType::I64, true),
            make_field("not_pk", FieldType::String, false),
            make_field("pk2", FieldType::I64, true),
        ],
        ..Default::default()
    };

    let pk = def.primary_key().expect("应找到主键");

    assert_eq!(pk.name, "pk1", "多个主键时应返回第一个");
}

// ---------------------------------------------------------------------------
// find_field()
// ---------------------------------------------------------------------------

#[test]
fn find_field_returns_none_for_missing_name() {
    let def = make_entity();

    let result = def.find_field("nonexistent");

    assert!(result.is_none(), "不存在的字段名应返回 None");
}

#[test]
fn find_field_returns_field_by_name() {
    let def = make_entity();

    let field = def.find_field("name").expect("应找到 name 字段");

    assert_eq!(field.name, "name", "返回的字段名应与查询名一致");
    assert_eq!(field.field_type, FieldType::String, "字段类型应正确");
}

#[test]
fn find_field_returns_pk_field() {
    let def = make_entity();

    let field = def.find_field("id").expect("应找到 id 字段");

    assert!(field.primary_key, "id 应为 primary_key=true");
}

// ---------------------------------------------------------------------------
// indexed_fields()
// ---------------------------------------------------------------------------

#[test]
fn indexed_fields_returns_empty_when_none_indexed() {
    let def = make_entity();

    let indexed = def.indexed_fields();

    assert!(indexed.is_empty(), "无 indexed 字段时应返回空 Vec");
}

#[test]
fn indexed_fields_returns_only_indexed_fields() {
    let def = EntityDef {
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                indexed: true,
                ..Default::default()
            },
            make_field("name", FieldType::String, false),
            FieldDef {
                name: "status".to_string(),
                field_type: FieldType::String,
                indexed: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let indexed = def.indexed_fields();

    assert_eq!(indexed.len(), 2, "应有 2 个 indexed 字段");
    let names: Vec<&str> = indexed.iter().map(|f| f.name.as_str()).collect();
    assert!(names.contains(&"id"), "应包含 id");
    assert!(names.contains(&"status"), "应包含 status");
    assert!(!names.contains(&"name"), "不应包含 name");
}

// ---------------------------------------------------------------------------
// zone_map_fields()
// ---------------------------------------------------------------------------

#[test]
fn zone_map_fields_returns_empty_when_none_zonemap() {
    let def = make_entity();

    let zones = def.zone_map_fields();

    assert!(zones.is_empty(), "无 zone_map 字段时应返回空 Vec");
}

#[test]
fn zone_map_fields_returns_only_zonemap_fields() {
    let def = EntityDef {
        fields: vec![
            FieldDef {
                name: "ts".to_string(),
                field_type: FieldType::I64,
                zone_map: true,
                ..Default::default()
            },
            make_field("value", FieldType::F64, false),
            FieldDef {
                name: "category".to_string(),
                field_type: FieldType::String,
                zone_map: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let zones = def.zone_map_fields();

    assert_eq!(zones.len(), 2, "应有 2 个 zone_map 字段");
    let names: Vec<&str> = zones.iter().map(|f| f.name.as_str()).collect();
    assert!(names.contains(&"ts"), "应包含 ts");
    assert!(names.contains(&"category"), "应包含 category");
}

// ---------------------------------------------------------------------------
// embed_fields()
// ---------------------------------------------------------------------------

#[test]
fn embed_fields_returns_empty_when_none_embed() {
    let def = make_entity();

    let embeds = def.embed_fields();

    assert!(embeds.is_empty(), "无 embed 字段时应返回空 Vec");
}

#[test]
fn embed_fields_returns_only_embed_fields() {
    let def = EntityDef {
        fields: vec![
            make_field("id", FieldType::I64, true),
            FieldDef {
                name: "title".to_string(),
                field_type: FieldType::String,
                embed: true,
                max_length: None,
                ..Default::default()
            },
            FieldDef {
                name: "content".to_string(),
                field_type: FieldType::String,
                embed: true,
                max_length: None,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let embeds = def.embed_fields();

    assert_eq!(embeds.len(), 2, "应有 2 个 embed 字段");
    let names: Vec<&str> = embeds.iter().map(|f| f.name.as_str()).collect();
    assert!(names.contains(&"title"), "应包含 title");
    assert!(names.contains(&"content"), "应包含 content");
}

// ---------------------------------------------------------------------------
// hidden_field_names()
// ---------------------------------------------------------------------------

#[test]
fn hidden_field_names_returns_empty_when_none_hidden() {
    let def = make_entity();

    let hidden = def.hidden_field_names();

    assert!(hidden.is_empty(), "无 hidden 字段时应返回空集合");
}

#[test]
fn hidden_field_names_returns_hidden_field_names() {
    let def = EntityDef {
        fields: vec![
            make_field("id", FieldType::I64, true),
            FieldDef {
                name: "password".to_string(),
                field_type: FieldType::String,
                hidden: true,
                ..Default::default()
            },
            FieldDef {
                name: "token".to_string(),
                field_type: FieldType::String,
                hidden: true,
                ..Default::default()
            },
            make_field("username", FieldType::String, false),
        ],
        ..Default::default()
    };

    let hidden = def.hidden_field_names();

    assert_eq!(hidden.len(), 2, "应有 2 个 hidden 字段名");
    assert!(hidden.contains("password"), "应包含 password");
    assert!(hidden.contains("token"), "应包含 token");
    assert!(!hidden.contains("username"), "不应包含 username");
}

/// hidden_field_names 返回 HashSet<&str>
#[test]
fn hidden_field_names_returns_hashset_of_str() {
    let def = EntityDef {
        fields: vec![FieldDef {
            name: "secret".to_string(),
            field_type: FieldType::String,
            hidden: true,
            ..Default::default()
        }],
        ..Default::default()
    };

    let hidden = def.hidden_field_names();

    // 类型检查：应可对 &str 查询
    let expected: HashSet<&str> = ["secret"].iter().copied().collect();
    assert_eq!(hidden, expected, "hidden_field_names 应与期望集合一致");
}

// ---------------------------------------------------------------------------
// sensitive_field_names()
// ---------------------------------------------------------------------------

#[test]
fn sensitive_field_names_returns_empty_when_none_sensitive() {
    let def = make_entity();

    let sensitive = def.sensitive_field_names();

    assert!(sensitive.is_empty(), "无 sensitive 字段时应返回空集合");
}

#[test]
fn sensitive_field_names_returns_sensitive_field_names() {
    let def = EntityDef {
        fields: vec![
            make_field("id", FieldType::I64, true),
            FieldDef {
                name: "phone".to_string(),
                field_type: FieldType::String,
                sensitive: true,
                ..Default::default()
            },
            FieldDef {
                name: "id_card".to_string(),
                field_type: FieldType::String,
                sensitive: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let sensitive = def.sensitive_field_names();

    assert_eq!(sensitive.len(), 2, "应有 2 个 sensitive 字段名");
    assert!(sensitive.contains("phone"), "应包含 phone");
    assert!(sensitive.contains("id_card"), "应包含 id_card");
    assert!(!sensitive.contains("id"), "不应包含 id");
}

// ---------------------------------------------------------------------------
// validate_fields()
// ---------------------------------------------------------------------------

#[test]
fn validate_fields_returns_ok_for_empty_list() {
    let def = make_entity();

    let result = def.validate_fields(&[]);

    assert!(result.is_ok(), "空字段列表验证应通过");
}

#[test]
fn validate_fields_returns_ok_for_all_existing_fields() {
    let def = make_entity();
    let fields = vec!["id".to_string(), "name".to_string()];

    let result = def.validate_fields(&fields);

    assert!(result.is_ok(), "全部存在的字段验证应通过");
}

#[test]
fn validate_fields_returns_error_for_missing_field() {
    let def = make_entity();
    let fields = vec!["missing_field".to_string()];

    let result = def.validate_fields(&fields);

    assert!(result.is_err(), "不存在的字段应返回错误");
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("missing_field"),
        "错误消息应包含缺失字段名，实际: {}",
        err
    );
}

#[test]
fn validate_fields_returns_error_on_first_missing() {
    let def = make_entity();
    let fields = vec![
        "id".to_string(),
        "missing1".to_string(),
        "missing2".to_string(),
    ];

    let result = def.validate_fields(&fields);

    // 应在第一个缺失字段处停止（valid 存在，missing1 不存在）
    assert!(result.is_err(), "第一个缺失字段应触发错误");
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("missing1"),
        "错误应指向第一个缺失字段 missing1，实际: {}",
        err
    );
    assert!(!err.contains("missing2"), "不应包含 missing2（未迭代到）");
}

// ---------------------------------------------------------------------------
// serde derive 往返
// ---------------------------------------------------------------------------

#[test]
fn entitydef_serde_roundtrip_via_json() {
    let original = EntityDef {
        table_name: "products".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                indexed: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                nullable: false,
                embed: true,
                max_length: None,
                sensitive: true,
                ..Default::default()
            },
        ],
        relations: std::collections::HashMap::new(),
        mode: NamespaceMode::Legacy,
        checks: std::collections::HashMap::new(),
    foreign_keys: std::collections::HashMap::new(),
    indexes: std::collections::HashMap::new(),
};

    let json = serde_json::to_string(&original).expect("序列化应成功");
    let restored: EntityDef = serde_json::from_str(&json).expect("反序列化应成功");

    assert_eq!(
        restored.table_name, original.table_name,
        "table_name 应一致"
    );
    assert_eq!(restored.fields.len(), 2, "fields 数量应一致");
    assert_eq!(restored.mode, NamespaceMode::Legacy, "mode 应保留 Legacy");
    assert_eq!(restored.fields[0].name, "id", "第一字段名应保留");
    assert!(restored.fields[1].sensitive, "sensitive 属性应保留");
}

/// #[serde(default)] 验证：mode 字段不存在时使用 Region
#[test]
fn serde_defaults_mode_to_region_when_missing() {
    let json = r#"{"table_name":"t","fields":[],"relations":{}}"#;

    let def: EntityDef = serde_json::from_str(json).expect("反序列化应成功");

    assert_eq!(
        def.mode,
        NamespaceMode::Region,
        "mode 缺失时 #[serde(default)] 应为 Region"
    );
}
