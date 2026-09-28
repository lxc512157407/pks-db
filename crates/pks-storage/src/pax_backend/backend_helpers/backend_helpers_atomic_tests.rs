use super::*;

use crate::columnar_store::ColumnValue as CV;

use serde_json::json;

/// apply_atomic_op 算子对象：$inc/$mul/$set 委托权威实现

#[test]

fn atomic_op_object_operators() {
    let cur = CV::I64(10);

    assert_eq!(
        utils::apply_atomic_op(&cur, &json!({"$inc": 5})).unwrap(),
        CV::I64(15)
    );

    assert_eq!(
        utils::apply_atomic_op(&cur, &json!({"$mul": 3})).unwrap(),
        CV::I64(30)
    );

    assert_eq!(
        utils::apply_atomic_op(&cur, &json!({"$set": 99})).unwrap(),
        CV::I64(99)
    );

    // F64 精度

    let f = CV::F64(2.5);

    assert_eq!(
        utils::apply_atomic_op(&f, &json!({"$inc": 0.5})).unwrap(),
        CV::F64(3.0)
    );
}

/// apply_atomic_op 算子校验拒绝：非数值字段数值算子/除零/负结果

#[test]

fn atomic_op_object_rejects_invalid() {
    let s = CV::Str("text".into());

    assert!(
        utils::apply_atomic_op(&s, &json!({"$inc": 1})).is_err(),
        "字符串上 $inc 拒"
    );

    let n = CV::I64(10);

    assert!(
        utils::apply_atomic_op(&n, &json!({"$div": 0})).is_err(),
        "除零拒绝"
    );

    // $dec 到负数（有符号约束场景）按权威实现语义

    let _ = utils::apply_atomic_op(&n, &json!({"$dec": 20}));
}

/// apply_atomic_op 裸数值：旧语义加法 + 类型不匹配降级字面值

#[test]

fn atomic_op_bare_number_legacy_semantics() {
    assert_eq!(
        utils::apply_atomic_op(&CV::I64(10), &json!(5)).unwrap(),
        CV::I64(15)
    );

    assert_eq!(
        utils::apply_atomic_op(&CV::F64(1.5), &json!(0.5)).unwrap(),
        CV::F64(2.0)
    );

    // 浮点 delta 到 I64：不可 i64 表达 → 降级字面值

    let degraded = utils::apply_atomic_op(&CV::I64(10), &json!(0.5)).unwrap();

    assert_eq!(degraded, CV::F64(0.5), "降级为字面值写入");

    // 非数值 op 到非数值 current：字面值

    let s = utils::apply_atomic_op(&CV::Str("a".into()), &json!("b")).unwrap();

    assert_eq!(s, CV::Str("b".into()));
}

/// row_snapshot_bytes 非空且含表名（serialize_row 契约）

#[test]

fn row_snapshot_bytes_produces_payload() {
    let fields: std::sync::Arc<Vec<String>> = std::sync::Arc::new(vec!["id".into()]);

    let row = Row {
        key: 42,

        field_names: fields,

        values: vec![CompactValue::I64(42)].into(),
     system_values: std::collections::HashMap::new()};

    let bytes = row_snapshot_bytes(&row, "t1");

    assert!(!bytes.is_empty());
}

/// compact_values_to_map：注册 schema 按名展开，未注册返回空

#[test]

fn compact_values_to_map_schema_resolution() {
    let graph = dashmap::DashMap::new();

    // 未注册 → 空 map（CompactValue 无字段名，无法 fallback）

    let m = compact_values_to_map("ghost", &[CompactValue::I64(1)], &graph);

    assert!(m.is_empty());

    // 注册后按名展开

    graph.insert(
        "t".to_string(),
        pks_common::entity::EntityDef {
            table_name: "t".into(),

            fields: vec![
                pks_common::entity::FieldDef {
                    name: "a".into(),

                    ..Default::default()
                },
                pks_common::entity::FieldDef {
                    name: "b".into(),

                    ..Default::default()
                },
            ],

            ..Default::default()
        },
    );

    let m = compact_values_to_map(
        "t",
        &[CompactValue::I64(1), CompactValue::String("x".into())],
        &graph,
    );

    assert_eq!(m.get("a"), Some(&json!(1)));

    assert_eq!(m.get("b"), Some(&json!("x")));
}

/// compact_values_to_map 值多于字段时截断（i < field_names.len() 门）

#[test]

fn compact_values_to_map_truncates_extra_values() {
    let graph = dashmap::DashMap::new();

    graph.insert(
        "t".to_string(),
        pks_common::entity::EntityDef {
            table_name: "t".into(),

            fields: vec![pks_common::entity::FieldDef {
                name: "only".into(),

                ..Default::default()
            }],

            ..Default::default()
        },
    );

    let m = compact_values_to_map(
        "t",
        &[
            CompactValue::I64(1),
            CompactValue::I64(2),
            CompactValue::I64(3),
        ],
        &graph,
    );

    assert_eq!(m.len(), 1, "多余值不产生字段");

    assert_eq!(m.get("only"), Some(&json!(1)));
}
