use super::*;
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef, TimeUnit};
use datafusion::arrow::datatypes::{Int32Type, Int64Type, Float64Type};
use super::*;
use datafusion::arrow::array::{
    AsArray as _, BooleanArray, Float64Array, Int32Array, Int64Array, StringArray,
    TimestampSecondArray,
};
use std::sync::Arc;

// --- normalize_name ---

#[test]
fn normalize_basic() {
    assert_eq!(normalize_name("User_ID"), "userid");
    assert_eq!(normalize_name("order-id"), "orderid");
    assert_eq!(normalize_name("Amount"), "amount");
    assert_eq!(normalize_name(""), "");
}

// --- edit_distance ---

#[test]
fn edit_distance_basic() {
    assert_eq!(edit_distance("", ""), 0);
    assert_eq!(edit_distance("abc", "abc"), 0);
    assert_eq!(edit_distance("abc", "abd"), 1);
    assert_eq!(edit_distance("kitten", "sitting"), 3);
    assert_eq!(edit_distance("", "abc"), 3);
}

// --- MappingEngine::infer ---

#[test]
fn infer_exact_match() {
    let engine = MappingEngine::new();

    // 构造源 Schema：user_id (Int64), name (Utf8), amount (Float64)
    let source_schema = Arc::new(Schema::new(vec![
        datafusion::arrow::datatypes::Field::new("user_id", DataType::Int64, false),
        datafusion::arrow::datatypes::Field::new("name", DataType::Utf8, true),
        datafusion::arrow::datatypes::Field::new("amount", DataType::Float64, true),
    ]));

    // 构造目标 EntityDef：相同字段名
    let target = EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "user_id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "amount".into(),
                field_type: FieldType::F64,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let result = engine.infer(&source_schema, &target);

    // 应匹配 3 个字段
    assert_eq!(result.mappings.len(), 3);
    assert!(
        result.risks.is_empty(),
        "精确匹配不应有风险: {:?}",
        result.risks
    );
}

#[test]
fn infer_fuzzy_match() {
    let engine = MappingEngine::new();

    // 源字段名大小写差异 + 下划线
    // - "user_id" → "UserID"（归一化后 userid = userid，精确匹配）
    // - "phone_number" → "phone-num"（归一化后 phonenumber = phonenum，编辑距离1）
    let source_schema = Arc::new(Schema::new(vec![
        datafusion::arrow::datatypes::Field::new("user_id", DataType::Int64, false),
        datafusion::arrow::datatypes::Field::new("phone_number", DataType::Utf8, true),
    ]));

    let target = EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "UserID".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "phone_num".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let result = engine.infer(&source_schema, &target);
    assert_eq!(
        result.mappings.len(),
        2,
        "期望精确匹配 user_id + 模糊匹配 phone"
    );
}

#[test]
fn infer_detects_type_narrowing() {
    let engine = MappingEngine::new();

    // 源为 Utf8，目标为 I64 → TypeNarrowing 风险
    let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
        "id",
        DataType::Utf8,
        false,
    )]));

    let target = EntityDef {
        table_name: "t".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    };

    let result = engine.infer(&source_schema, &target);
    assert_eq!(result.mappings.len(), 1);
    assert!(matches!(
        result.mappings[0].transform,
        TransformRule::ParseInt
    ));
    assert!(result.risks.len() >= 1);
    assert!(matches!(result.risks[0], RiskLevel::TypeNarrowing { .. }));
}

#[test]
fn infer_detects_precision_loss() {
    let engine = MappingEngine::new();

    let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
        "price",
        DataType::Decimal128(18, 4),
        false,
    )]));

    let target = EntityDef {
        table_name: "t".into(),
        fields: vec![FieldDef {
            name: "price".into(),
            field_type: FieldType::F64,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    };

    let result = engine.infer(&source_schema, &target);
    assert!(
        result
            .risks
            .iter()
            .any(|r| matches!(r, RiskLevel::PrecisionLoss { .. }))
    );
}

#[test]
fn infer_missing_required() {
    let engine = MappingEngine::new();

    // 源只有 user_id，目标有 user_id + name（NOT NULL）
    let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
        "user_id",
        DataType::Int64,
        false,
    )]));

    let target = EntityDef {
        table_name: "t".into(),
        fields: vec![
            FieldDef {
                name: "user_id".into(),
                field_type: FieldType::I64,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                nullable: false, // 必填
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let result = engine.infer(&source_schema, &target);
    assert_eq!(result.mappings.len(), 1);
    assert!(
        result
            .risks
            .iter()
            .any(|r| matches!(r, RiskLevel::MissingRequired { .. }))
    );
}

#[test]
fn infer_no_risk_for_nullable_optional() {
    let engine = MappingEngine::new();

    // 源只有 user_id，目标有 user_id + name（Nullable）→ 不应有风险
    let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
        "user_id",
        DataType::Int64,
        false,
    )]));

    let target = EntityDef {
        table_name: "t".into(),
        fields: vec![
            FieldDef {
                name: "user_id".into(),
                field_type: FieldType::I64,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                nullable: true, // 可空
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let result = engine.infer(&source_schema, &target);
    assert!(result.risks.is_empty());
}

#[test]
fn mapping_direct_helper() {
    let m = FieldMapping::direct("id", "id", "Int64", FieldType::I64);
    assert_eq!(m.transform, TransformRule::Direct);
    assert!(m.risk.is_none());
}

#[test]
fn risk_severity_ordering() {
    let risks = vec![
        RiskLevel::LengthTruncation {
            source_len: 10,
            target_len: 5,
        },
        RiskLevel::MissingRequired {
            target_field: "x".into(),
        },
        RiskLevel::PrecisionLoss { detail: "".into() },
        RiskLevel::TypeNarrowing { detail: "".into() },
    ];
    let sorted: Vec<u8> = risks.iter().map(RiskLevel::severity).collect();
    assert_eq!(sorted, vec![1, 4, 2, 3]);
}

// --- MappingTemplate 存储 ---

#[test]
fn template_save_load_roundtrip() {
    let db = crate::engine::PksDb::open_memory().expect("open_memory");
    let engine = MappingEngine::new();

    let source_schema = Arc::new(Schema::new(vec![
        datafusion::arrow::datatypes::Field::new("id", DataType::Int64, false),
        datafusion::arrow::datatypes::Field::new("name", DataType::Utf8, true),
    ]));
    let target = EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let result = engine.infer(&source_schema, &target);
    let template = MappingTemplate::from_result("test_template", "CSV", "users", &result);

    save_template(&db, &template).expect("save");
    let loaded = load_template(&db, "test_template")
        .expect("load")
        .expect("exists");
    assert_eq!(loaded.name, "test_template");
    assert_eq!(loaded.source_type, "CSV");
    assert_eq!(loaded.target_table, "users");
    assert_eq!(loaded.mappings.len(), 2);
    assert_eq!(loaded.use_count, 0);
}

#[test]
fn template_list_and_delete() {
    let db = crate::engine::PksDb::open_memory().expect("open_memory");
    let engine = MappingEngine::new();

    let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
        "id",
        DataType::Int64,
        false,
    )]));
    let target = EntityDef {
        table_name: "t".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    };
    let result = engine.infer(&source_schema, &target);

    save_template(
        &db,
        &MappingTemplate::from_result("tpl_a", "PG", "t", &result),
    )
    .unwrap();
    save_template(
        &db,
        &MappingTemplate::from_result("tpl_b", "MySQL", "t", &result),
    )
    .unwrap();

    let list = list_templates(&db).unwrap();
    assert_eq!(list.len(), 2);

    // 按 use_count 降序（都=0，顺序不确定）
    assert!(list.iter().any(|t| t.name == "tpl_a"));
    assert!(list.iter().any(|t| t.name == "tpl_b"));

    delete_template(&db, "tpl_a").unwrap();
    let list2 = list_templates(&db).unwrap();
    assert_eq!(list2.len(), 1);
    assert_eq!(list2[0].name, "tpl_b");
}

#[test]
fn template_record_use() {
    let db = crate::engine::PksDb::open_memory().expect("open_memory");
    let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
        "id",
        DataType::Int64,
        false,
    )]));
    let target = EntityDef {
        table_name: "t".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    };
    let result = MappingEngine::new().infer(&source_schema, &target);
    save_template(
        &db,
        &MappingTemplate::from_result("used_tpl", "CSV", "t", &result),
    )
    .unwrap();

    record_template_use(&db, "used_tpl").unwrap();
    let loaded = load_template(&db, "used_tpl").unwrap().expect("exists");
    assert_eq!(loaded.use_count, 1);
    assert!(loaded.last_used.is_some());
}

#[test]
fn template_save_overwrite_keeps_use_count() {
    let db = crate::engine::PksDb::open_memory().expect("open_memory");
    let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
        "id",
        DataType::Int64,
        false,
    )]));
    let target = EntityDef {
        table_name: "t".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    };
    let result = MappingEngine::new().infer(&source_schema, &target);
    let mut tpl = MappingTemplate::from_result("overwrite_tpl", "CSV", "t", &result);
    save_template(&db, &tpl).unwrap();
    record_template_use(&db, "overwrite_tpl").unwrap();

    // 覆盖映射规则（use_count 应保留）
    tpl.mappings.push(FieldMapping::direct(
        "new_col",
        "new_col",
        "Utf8",
        FieldType::String,
    ));
    save_template(&db, &tpl).unwrap();

    let loaded = load_template(&db, "overwrite_tpl")
        .unwrap()
        .expect("exists");
    assert_eq!(loaded.use_count, 1);
    assert_eq!(loaded.mappings.len(), 2);
}

#[test]
fn infer_with_samples_detects_length_truncation() {
    // 源 schema：name(Utf8) + age(Int64)
    let source_schema = Arc::new(Schema::new(vec![
        datafusion::arrow::datatypes::Field::new("name", DataType::Utf8, false),
        datafusion::arrow::datatypes::Field::new("age", DataType::Int64, true),
    ]));
    // 预览数据：name 最长 25 字符（"这是一个非常长的部门名称"）
    let batch = RecordBatch::try_new(
        source_schema.clone(),
        vec![
            Arc::new(StringArray::from(vec![
                Some("Alice"),
                Some("Bob"),
                Some("这是一个非常长的部门名称"),
            ])),
            Arc::new(Int64Array::from(vec![Some(30), Some(25), Some(22)])),
        ],
    )
    .unwrap();

    // 目标表：name 限长 10，age 不限
    let target = EntityDef {
        table_name: "t".into(),
        fields: vec![
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                max_length: Some(10),
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let engine = MappingEngine::new();
    let result = engine.infer_with_samples(&source_schema, &target, &[batch]);

    // name 列应产生 LengthTruncation 风险（12 > 10）
    // "这是一个非常长的部门名称" = 12 个中文字符
    let name_mapping = result
        .mappings
        .iter()
        .find(|m| m.source_field == "name")
        .expect("name mapping exists");
    assert!(name_mapping.risk.is_some());
    match &name_mapping.risk {
        Some(RiskLevel::LengthTruncation {
            source_len,
            target_len,
        }) => {
            assert_eq!(*source_len, 12);
            assert_eq!(*target_len, 10);
        }
        _ => panic!("expected LengthTruncation"),
    }

    // age 列无风险
    let age_mapping = result
        .mappings
        .iter()
        .find(|m| m.source_field == "age")
        .expect("age mapping exists");
    assert!(age_mapping.risk.is_none());
}

/// A5 回归测试：anagram 名字（"ab"/"ba"）在旧"字节求和"策略下必碰撞
/// （和均为 195），互相覆盖。SipHash key 后两者应独立存取。
#[test]
fn template_anagram_names_no_collision() {
    let db = crate::engine::PksDb::open_memory().expect("open_memory");
    let engine = MappingEngine::new();

    let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
        "id",
        DataType::Int64,
        false,
    )]));
    let target = EntityDef {
        table_name: "t".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    };
    let result = engine.infer(&source_schema, &target);

    // 保存 "ab" → 再保存 "ba"（旧策略 "ba" 会覆盖 "ab"）
    let t_ab = MappingTemplate::from_result("ab", "CSV", "t", &result);
    let t_ba = MappingTemplate::from_result("ba", "CSV", "t", &result);
    save_template(&db, &t_ab).expect("save ab");
    save_template(&db, &t_ba).expect("save ba");

    // 两者必须独立存在（旧策略下 load "ab" 会返回 None）
    let loaded_ab = load_template(&db, "ab")
        .expect("load ab")
        .expect("ab exists");
    let loaded_ba = load_template(&db, "ba")
        .expect("load ba")
        .expect("ba exists");
    assert_eq!(loaded_ab.name, "ab");
    assert_eq!(loaded_ba.name, "ba");

    // list 应返回 2 个（不是 1 个）
    let all = list_templates(&db).expect("list");
    assert_eq!(all.len(), 2, "两个 anagram 模板应独立存在");

    // 删除 "ab" 不应影响 "ba"
    assert!(delete_template(&db, "ab").expect("delete ab"));
    assert!(load_template(&db, "ab").expect("load ab").is_none());
    assert!(load_template(&db, "ba").expect("load ba").is_some());
}

/// A5 回归测试：`stable_str_key` 确定性 + anagram 不碰撞。
#[test]
fn stable_str_key_deterministic_and_no_anagram_collision() {
    assert_eq!(stable_str_key("hello"), stable_str_key("hello"));
    // "ab" 与 "ba" 字节和都是 195，但 SipHash 结果必须不同
    assert_ne!(stable_str_key("ab"), stable_str_key("ba"));
    assert_ne!(stable_str_key("listen"), stable_str_key("silent"));
}

/// A2+C2 回归：流式逐批 apply_mapping_with_defaults + build_target_schema 组合。
/// 模拟"两个 batch 流式到达，每批独立做列重命名+类型转换"的场景，验证：
/// 1) build_target_schema 只构建一次，两批复用结果一致；
/// 2) 跨批的列名/类型转换结果正确（Direct + Truncate）。
#[test]
fn streaming_apply_mapping_multi_batch() {
    use crate::entity::FieldType;
    use datafusion::arrow::array::{AsArray as _, Int64Array, StringArray};
    use datafusion::arrow::datatypes::{DataType, Field};
    use std::sync::Arc as StdArc;

    // 源 schema: src_id Int64, src_name Utf8
    let src_schema = StdArc::new(datafusion::arrow::datatypes::Schema::new(vec![
        Field::new("src_id", DataType::Int64, false),
        Field::new("src_name", DataType::Utf8, false),
    ]));

    // 两个批次（模拟流式逐批到达）
    let batch1 = RecordBatch::try_new(
        src_schema.clone(),
        vec![
            StdArc::new(Int64Array::from(vec![1, 2])),
            StdArc::new(StringArray::from(vec!["alice", "bob"])),
        ],
    )
    .unwrap();
    let batch2 = RecordBatch::try_new(
        src_schema.clone(),
        vec![
            StdArc::new(Int64Array::from(vec![3])),
            StdArc::new(StringArray::from(vec!["charlie_the_long_name"])),
        ],
    )
    .unwrap();

    // 映射规则：src_id→id (Direct), src_name→name (Truncate 5)
    let mappings = vec![
        FieldMapping {
            source_field: "src_id".into(),
            target_field: "id".into(),
            source_type: "Int64".into(),
            target_type: FieldType::I64,
            transform: TransformRule::Direct,
            risk: None,
        },
        FieldMapping {
            source_field: "src_name".into(),
            target_field: "name".into(),
            source_type: "Utf8".into(),
            target_type: FieldType::String,
            transform: TransformRule::Truncate(5),
            risk: None,
        },
    ];

    // 预构建目标 schema（流式场景只构建一次）
    let target_schema = build_target_schema(&mappings);
    assert_eq!(target_schema.fields().len(), 2);
    assert_eq!(target_schema.field(0).name(), "id");
    assert_eq!(target_schema.field(1).name(), "name");

    // 第一批
    let out1 =
        apply_mapping_with_defaults(&[batch1], &mappings, target_schema.clone()).unwrap();
    assert_eq!(out1.len(), 1);
    assert_eq!(out1[0].num_rows(), 2);
    let id_col1 = out1[0]
        .column(0)
        .as_primitive::<datafusion::arrow::datatypes::Int64Type>();
    assert_eq!(id_col1.value(0), 1);
    assert_eq!(id_col1.value(1), 2);
    let name_col1 = out1[0].column(1).as_string::<i32>();
    assert_eq!(name_col1.value(0), "alice");
    assert_eq!(name_col1.value(1), "bob"); // len ≤ 5, 不截断

    // 第二批（复用同一 target_schema）
    let out2 = apply_mapping_with_defaults(&[batch2], &mappings, target_schema).unwrap();
    assert_eq!(out2.len(), 1);
    assert_eq!(out2[0].num_rows(), 1);
    let name_col2 = out2[0].column(1).as_string::<i32>();
    assert_eq!(name_col2.value(0), "charl"); // Truncate(5) → "charl"
}

// ===== 缺口测试：transform 执行面 =====

/// ParseInt：解析失败 → null（不抛错，保留行但值为 null）
#[test]
fn transform_parse_int_failure_yields_null() {
    let schema = Arc::new(Schema::new(vec![Field::new("v", DataType::Utf8, true)]));
    let batch = RecordBatch::try_new(
        schema,
        vec![Arc::new(StringArray::from(vec![
            Some("123"),
            Some("abc"),     // 解析失败 → null
            Some("456"),
            Some(""),       // 空串解析失败 → null
            None,           // 原本 null
        ]))],
    )
    .unwrap();

    let mappings = vec![FieldMapping {
        source_field: "v".into(),
        target_field: "v".into(),
        source_type: "Utf8".into(),
        target_type: FieldType::I64,
        transform: TransformRule::ParseInt,
        risk: None,
    }];
    let target_schema = build_target_schema(&mappings);
    let out = apply_mapping_with_defaults(&[batch], &mappings, target_schema).unwrap();
    let col = out[0].column(0).as_primitive::<Int64Type>();

    assert_eq!(col.value(0), 123);
    assert!(col.is_null(1)); // "abc" → null
    assert_eq!(col.value(2), 456);
    assert!(col.is_null(3)); // "" → null
    assert!(col.is_null(4)); // 原 null
}

/// ToMillis：Timestamp(Second) → Int64（秒转毫秒）
#[test]
fn transform_to_millis() {
    let schema = Arc::new(Schema::new(vec![Field::new("ts", DataType::Timestamp(TimeUnit::Second, None), true)]));
    let batch = RecordBatch::try_new(
        schema,
        vec![Arc::new(TimestampSecondArray::from(vec![
            Some(1700000000),  // 2023-11-14 22:13:20
            None,
        ]))],
    )
    .unwrap();

    let mappings = vec![FieldMapping {
        source_field: "ts".into(),
        target_field: "ts_ms".into(),
        source_type: "Timestamp(Second)".into(),
        target_type: FieldType::I64,
        transform: TransformRule::ToMillis,
        risk: None,
    }];
    let target_schema = build_target_schema(&mappings);
    let out = apply_mapping_with_defaults(&[batch], &mappings, target_schema).unwrap();
    let col = out[0].column(0).as_primitive::<Int64Type>();

    assert_eq!(col.value(0), 1700000000 * 1000);
    assert!(col.is_null(1));
}

/// Round：Float64 四舍五入到指定小数位
#[test]
fn transform_round() {
    let schema = Arc::new(Schema::new(vec![Field::new("v", DataType::Float64, true)]));
    let batch = RecordBatch::try_new(
        schema,
        vec![Arc::new(Float64Array::from(vec![
            Some(3.1415926),
            Some(2.999),
            Some(-1.456),
            None,
        ]))],
    )
    .unwrap();

    let mappings = vec![FieldMapping {
        source_field: "v".into(),
        target_field: "v".into(),
        source_type: "Float64".into(),
        target_type: FieldType::F64,
        transform: TransformRule::Round(2),
        risk: None,
    }];
    let target_schema = build_target_schema(&mappings);
    let out = apply_mapping_with_defaults(&[batch], &mappings, target_schema).unwrap();
    let col = out[0].column(0).as_primitive::<Float64Type>();

    assert!((col.value(0) - 3.14).abs() < 1e-6);
    assert!((col.value(1) - 3.0).abs() < 1e-6);
    assert!((col.value(2) - (-1.46)).abs() < 1e-6);
    assert!(col.is_null(3));
}

/// Truncate：按字符截断（非字节，中文按字符计量）
#[test]
fn transform_truncate_chinese_by_char() {
    let schema = Arc::new(Schema::new(vec![Field::new("v", DataType::Utf8, true)]));
    let batch = RecordBatch::try_new(
        schema,
        vec![Arc::new(StringArray::from(vec![
            Some("你好世界"),     // 4 字符
            Some("AB"),           // 2 字符
            Some("这是一个测试"), // 5 字符
        ]))],
    )
    .unwrap();

    let mappings = vec![FieldMapping {
        source_field: "v".into(),
        target_field: "v".into(),
        source_type: "Utf8".into(),
        target_type: FieldType::String,
        transform: TransformRule::Truncate(3),
        risk: None,
    }];
    let target_schema = build_target_schema(&mappings);
    let out = apply_mapping_with_defaults(&[batch], &mappings, target_schema).unwrap();
    let col = out[0].column(0).as_string::<i32>();

    assert_eq!(col.value(0), "你好世");       // 截前 3 字符
    assert_eq!(col.value(1), "AB");           // 不超过，不截断
    assert_eq!(col.value(2), "这是一");        // 截前 3 字符
}

// ===== 缺口测试：fill_default 类型矩阵 =====

/// fill_default：Int64 → null 填充默认值
#[test]
fn fill_default_int64() {
    let arr: Arc<dyn Array> = Arc::new(Int64Array::from(vec![Some(1), None, Some(3)]));
    let filled = fill_default(&arr, &serde_json::json!(42));

    let col = filled.as_primitive::<Int64Type>();
    assert_eq!(col.value(0), 1);
    assert_eq!(col.value(1), 42); // null 被填充
    assert_eq!(col.value(2), 3);
}

/// fill_default：Float64 → null 填充默认值
#[test]
fn fill_default_float64() {
    let arr: Arc<dyn Array> = Arc::new(Float64Array::from(vec![Some(1.5), None, Some(3.5)]));
    let filled = fill_default(&arr, &serde_json::json!(2.5));

    let col = filled.as_primitive::<Float64Type>();
    assert!((col.value(0) - 1.5).abs() < 1e-6);
    assert!((col.value(1) - 2.5).abs() < 1e-6);
    assert!((col.value(2) - 3.5).abs() < 1e-6);
}

/// fill_default：Utf8 → null 填充默认值
#[test]
fn fill_default_utf8() {
    let arr: Arc<dyn Array> = Arc::new(StringArray::from(vec![Some("a"), None, Some("c")]));
    let filled = fill_default(&arr, &serde_json::json!("b"));

    let col = filled.as_string::<i32>();
    assert_eq!(col.value(0), "a");
    assert_eq!(col.value(1), "b");
    assert_eq!(col.value(2), "c");
}

/// fill_default：Boolean → null 填充默认值
#[test]
fn fill_default_boolean() {
    let arr: Arc<dyn Array> = Arc::new(BooleanArray::from(vec![Some(true), None, Some(false)]));
    let filled = fill_default(&arr, &serde_json::json!(true));

    let col = filled.as_boolean();
    assert_eq!(col.value(0), true);
    assert_eq!(col.value(1), true);
    assert_eq!(col.value(2), false);
}

/// fill_default：类型不符时回退（json 是字符串但目标是 Int64 → 默认为 0）
#[test]
fn fill_default_type_mismatch_fallback() {
    let arr: Arc<dyn Array> = Arc::new(Int64Array::from(vec![Some(1), None]));
    let filled = fill_default(&arr, &serde_json::json!("not_a_number"));

    let col = filled.as_primitive::<Int64Type>();
    assert_eq!(col.value(0), 1);
    assert_eq!(col.value(1), 0); // 解析失败默认为 0
}

/// fill_default：不支持的类型透传（不做填充）
#[test]
fn fill_default_unsupported_type_passthrough() {
    let arr: Arc<dyn Array> = Arc::new(Int32Array::from(vec![1, 2, 3]));
    let filled = fill_default(&arr, &serde_json::json!(0));

    // Int32 不在支持列表，应透传原数组
    assert_eq!(filled.as_primitive::<Int32Type>().value(0), 1);
    assert_eq!(filled.as_primitive::<Int32Type>().value(1), 2);
    assert_eq!(filled.as_primitive::<Int32Type>().value(2), 3);
}

// ===== 缺口测试：sample_column_max_lengths 中文字符计量 =====

/// sample_column_max_lengths：中文字符按字符计数（不按字节）
#[test]
fn sample_column_max_lengths_chinese_chars() {
    let schema = Arc::new(Schema::new(vec![Field::new("name", DataType::Utf8, true)]));
    let batch = RecordBatch::try_new(
        schema,
        vec![Arc::new(StringArray::from(vec![
            Some("你好"),             // 2 字符
            Some("世界"),             // 2 字符
            Some("北京"),             // 2 字符
            Some("上海"),             // 2 字符
            Some("你好世界"),        // 4 字符
        ]))],
    )
    .unwrap();

    let schema_ref = batch.schema();
    let max_lens = sample_column_max_lengths(&[batch], &schema_ref);
    assert_eq!(max_lens.get("name"), Some(&4), "中文字符应按字符计量，非字节");
}

/// sample_column_max_lengths：混排中英文字符数
#[test]
fn sample_column_max_lengths_mixed_chars() {
    let schema = Arc::new(Schema::new(vec![Field::new("v", DataType::Utf8, true)]));
    let batch = RecordBatch::try_new(
        schema,
        vec![Arc::new(StringArray::from(vec![
            Some("Hello"),        // 5 字符
            Some("你好"),          // 2 字符
            Some("Hello你好"),   // 7 字符
        ]))],
    )
    .unwrap();

    let schema_ref = batch.schema();
    let max_lens = sample_column_max_lengths(&[batch], &schema_ref);
    assert_eq!(max_lens.get("v"), Some(&7));
}

// ===== 缺口测试：is_table_missing 三形态 =====

/// is_table_missing：TableNotFound 形态
#[test]
fn is_table_missing_table_not_found() {
    let err = crate::error::PksError::TableNotFound("t".into());
    assert!(is_table_missing(&err));
}

/// is_table_missing：StorageError "namespace not found" 形态（bitcask 路径）
#[test]
fn is_table_missing_namespace_not_found() {
    let err = crate::error::PksError::StorageError("namespace not found: my_ns".into());
    assert!(is_table_missing(&err));
}

/// is_table_missing：StorageError "table X not found" 形态（PaxBackend do_scan）
#[test]
fn is_table_missing_table_not_found_storage_error() {
    let err = crate::error::PksError::StorageError("table t not found".into());
    assert!(is_table_missing(&err));
}

/// is_table_missing：StorageError 其他错误（非表缺失）→ false
#[test]
fn is_table_missing_other_storage_error() {
    let err = crate::error::PksError::StorageError("disk full".into());
    assert!(!is_table_missing(&err));
}

/// is_table_missing：ValidationError（非表缺失）→ false
#[test]
fn is_table_missing_validation_error() {
    let err = crate::error::PksError::ValidationError("invalid query".into());
    assert!(!is_table_missing(&err));
}
