#![allow(clippy::field_reassign_with_default)]
#![allow(clippy::cognitive_complexity)]
//! storage/pax_backend/pax_table.rs 覆盖率测试 — PAX 表管理
//!
//! 对标 src/storage/pax_backend/pax_table.rs：
//! - PaxTable::new：构造函数
//! - insert_row：JSON 路径写入，满 BLOCK_SIZE 旋转
//! - insert_compact_row：binary 路径写入，满 BLOCK_SIZE 旋转
//! - get：三路径点查（buffer_compact > buffer > blocks）
//! - update_row：更新列存块（含 flush_buffer_compact 前置）
//! - delete_row：软删除（含 flush_buffer_compact 前置）
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::pax_backend::PaxTable;
use pks_db::storage::pks_backend::CompactValue;
use serde_json::json;
use std::collections::HashMap;

/// 构造测试用 EntityDef（3 字段：id/name/score）。
fn make_entity() -> EntityDef {
    let mut e = EntityDef::default();
    e.fields = vec![
        FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

            default_expr: None,
},
        FieldDef {
            name: "name".into(),
            field_type: FieldType::String,
            primary_key: false,
            nullable: true,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

                    default_expr: None,
},
        FieldDef {
            name: "score".into(),
            field_type: FieldType::F64,
            primary_key: false,
            nullable: true,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

                    default_expr: None,
},
    ];
    e
}

/// 从 CompactValue 提取字符串表示（处理 SmallStr 和 String 两种变体）。
fn cv_to_str(cv: &CompactValue) -> String {
    match cv {
        CompactValue::SmallStr(s) => s.as_str().to_string(),
        CompactValue::String(s) => s.clone(),
        _ => panic!("Expected string variant"),
    }
}

// ════════════════════════════════════════════════════════════════════
// PaxTable::new
// ════════════════════════════════════════════════════════════════════

/// 测试 new 构造：字段名/索引/空缓冲区/空块正确初始化。
#[test]
fn pax_table_new_initial_state() {
    let entity = make_entity();
    let table = PaxTable::new(&entity);

    assert_eq!(table.field_names, vec!["id", "name", "score"]);
    assert_eq!(table.field_index.len(), 3);
    assert_eq!(table.field_index["id"], 0);
    assert_eq!(table.field_index["name"], 1);
    assert_eq!(table.field_index["score"], 2);
    assert!(table.blocks.is_empty());
    assert!(table.buffer.is_empty());
    assert!(table.buffer_compact.is_empty());
    assert!(table.key_index.is_empty());
    assert_eq!(table.total_rows, 0);
}

/// 测试 new 构造：空 schema（0 字段）。
#[test]
fn pax_table_new_empty_schema() {
    let entity = EntityDef::default();
    let table = PaxTable::new(&entity);

    assert!(table.field_names.is_empty());
    assert!(table.field_index.is_empty());
}

// ════════════════════════════════════════════════════════════════════
// insert_row (JSON 路径)
// ════════════════════════════════════════════════════════════════════

/// 测试 insert_row：单行写入缓冲区（未满不旋转）。
#[test]
fn insert_row_single_stays_in_buffer() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let mut values = HashMap::new();
    values.insert("id".into(), json!(1));
    values.insert("name".into(), json!("alice"));
    values.insert("score".into(), json!(95.5));
    table.insert_row(1, values);

    assert_eq!(table.buffer.len(), 1);
    assert!(table.blocks.is_empty(), "未满 BLOCK_SIZE 不应旋转");
}

/// 测试 insert_row：缺字段时 values_to_row 用 Null 填充。
#[test]
fn insert_row_missing_field_fills_null() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let mut values = HashMap::new();
    values.insert("id".into(), json!(1));
    table.insert_row(1, values);

    let row = table.get(1).expect("应能取到行");
    assert_eq!(row.key, 1);
    assert_eq!(row.values.len(), 3);
}

// ════════════════════════════════════════════════════════════════════
// insert_compact_row (binary 路径)
// ════════════════════════════════════════════════════════════════════

/// 测试 insert_compact_row：单行写入 buffer_compact。
#[test]
fn insert_compact_row_single_stays_in_buffer() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let values = vec![
        CompactValue::I64(1),
        CompactValue::String("bob".into()),
        CompactValue::F64(88.0),
    ];
    table.insert_compact_row(1, &values);

    assert_eq!(table.buffer_compact.len(), 1);
    assert!(table.buffer.is_empty());
    assert!(table.blocks.is_empty());
}

/// 测试 insert_compact_row：Null 值转换。
#[test]
fn insert_compact_row_null_value() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let values = vec![CompactValue::Null, CompactValue::Null, CompactValue::Null];
    table.insert_compact_row(5, &values);

    let row = table.get(5).expect("应能取到行");
    assert_eq!(row.key, 5);
}

// ════════════════════════════════════════════════════════════════════
// get 三路径点查
// ════════════════════════════════════════════════════════════════════

/// 测试 get：buffer_compact 优先（同 key 在 buffer 和 buffer_compact 都有时取 compact）。
#[test]
fn get_prefers_buffer_compact_over_buffer() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let mut json_values = HashMap::new();
    json_values.insert("id".into(), json!(1));
    json_values.insert("name".into(), json!("from_json"));
    json_values.insert("score".into(), json!(50.0));
    table.insert_row(1, json_values);

    let compact_values = vec![
        CompactValue::I64(1),
        CompactValue::String("from_compact".into()),
        CompactValue::F64(99.0),
    ];
    table.insert_compact_row(1, &compact_values);

    let row = table.get(1).expect("应取到行");
    assert_eq!(row.key, 1);
    assert_eq!(
        cv_to_str(&row.values[1]),
        "from_compact",
        "应返回 buffer_compact 的值"
    );
}

/// 测试 get：仅 buffer 有时返回 buffer 的值。
#[test]
fn get_from_buffer_when_no_compact() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let mut values = HashMap::new();
    values.insert("id".into(), json!(42));
    values.insert("name".into(), json!("buffer_only"));
    values.insert("score".into(), json!(77.0));
    table.insert_row(42, values);

    let row = table.get(42).expect("应取到行");
    assert_eq!(row.key, 42);
}

/// 测试 get：buffer_compact 逆序取最新（同 key 多次写入取最后）。
#[test]
fn get_compact_rev_iter_takes_latest() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    table.insert_compact_row(
        1,
        &[
            CompactValue::I64(1),
            CompactValue::I64(100),
            CompactValue::F64(1.0),
        ],
    );
    table.insert_compact_row(
        1,
        &[
            CompactValue::I64(1),
            CompactValue::I64(200),
            CompactValue::F64(2.0),
        ],
    );

    let row = table.get(1).expect("应取到行");
    match row.values[1] {
        CompactValue::I64(v) => assert_eq!(v, 200, "应取最新写入"),
        _ => panic!("应为 I64"),
    }
}

/// 测试 get：buffer 逆序取最新。
#[test]
fn get_buffer_rev_iter_takes_latest() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let mut v1 = HashMap::new();
    v1.insert("id".into(), json!(1));
    v1.insert("name".into(), json!("first"));
    v1.insert("score".into(), json!(10.0));
    table.insert_row(1, v1);

    let mut v2 = HashMap::new();
    v2.insert("id".into(), json!(1));
    v2.insert("name".into(), json!("second"));
    v2.insert("score".into(), json!(20.0));
    table.insert_row(1, v2);

    let row = table.get(1).expect("应取到行");
    assert_eq!(cv_to_str(&row.values[1]), "second", "应取最新写入");
}

/// 测试 get：从已旋转的 blocks 中查询。
#[test]
fn get_from_rotated_block() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let mut values = HashMap::new();
    values.insert("id".into(), json!(7));
    values.insert("name".into(), json!("rotated"));
    values.insert("score".into(), json!(60.0));
    table.insert_row(7, values);
    table.flush_buffer();

    assert!(!table.blocks.is_empty(), "应已旋转");

    let row = table.get(7).expect("应从 block 取到行");
    assert_eq!(row.key, 7);
}

/// 测试 get：不存在的 key 返回 None。
#[test]
fn get_missing_key_returns_none() {
    let entity = make_entity();
    let table = PaxTable::new(&entity);

    assert!(table.get(999).is_none());
}

/// 测试 get：已删除的 key 在 block 中返回 None。
#[test]
fn get_deleted_in_block_returns_none() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let mut values = HashMap::new();
    values.insert("id".into(), json!(1));
    values.insert("name".into(), json!("to_delete"));
    values.insert("score".into(), json!(50.0));
    table.insert_row(1, values);
    table.flush_buffer();

    let deleted = table.delete_row(1);
    assert!(deleted, "应删除成功");

    assert!(table.get(1).is_none(), "删除后应取不到");
}

// ════════════════════════════════════════════════════════════════════
// update_row
// ════════════════════════════════════════════════════════════════════

/// 测试 update_row：成功更新已旋转块中的字段。
#[test]
fn update_row_success() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let mut values = HashMap::new();
    values.insert("id".into(), json!(1));
    values.insert("name".into(), json!("original"));
    values.insert("score".into(), json!(50.0));
    table.insert_row(1, values);
    table.flush_buffer();

    let mut updates = HashMap::new();
    updates.insert("name".into(), json!("updated"));
    let ok = table.update_row(1, &updates);
    assert!(ok, "应更新成功");

    let row = table.get(1).expect("更新后应能取到");
    assert_eq!(cv_to_str(&row.values[1]), "updated");
}

/// 测试 update_row：不存在的 key 返回 false。
#[test]
fn update_row_missing_key_returns_false() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let mut updates = HashMap::new();
    updates.insert("name".into(), json!("x"));
    assert!(!table.update_row(999, &updates), "不存在 key 应返回 false");
}

/// 测试 update_row：先 flush buffer_compact 再更新。
#[test]
fn update_row_flushes_compact_buffer_first() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    table.insert_compact_row(
        1,
        &[
            CompactValue::I64(1),
            CompactValue::I64(100),
            CompactValue::F64(50.0),
        ],
    );
    let mut updates = HashMap::new();
    updates.insert("score".into(), json!(99.0));
    let ok = table.update_row(1, &updates);
    assert!(ok, "flush 后应能更新");
}

/// 测试 update_row：未知字段名被跳过。
#[test]
fn update_row_unknown_field_skipped() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let mut values = HashMap::new();
    values.insert("id".into(), json!(1));
    values.insert("name".into(), json!("x"));
    values.insert("score".into(), json!(50.0));
    table.insert_row(1, values);
    table.flush_buffer();

    let mut updates = HashMap::new();
    updates.insert("nonexistent_field".into(), json!(999));
    let ok = table.update_row(1, &updates);
    assert!(ok, "key 存在应返回 true（未知字段仅跳过）");
}

/// 测试 update_row：已删除的行更新返回 false。
#[test]
fn update_row_deleted_row_returns_false() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let mut values = HashMap::new();
    values.insert("id".into(), json!(1));
    values.insert("name".into(), json!("x"));
    values.insert("score".into(), json!(50.0));
    table.insert_row(1, values);
    table.flush_buffer();
    table.delete_row(1);

    let mut updates = HashMap::new();
    updates.insert("name".into(), json!("y"));
    assert!(!table.update_row(1, &updates), "已删除行应返回 false");
}

// ════════════════════════════════════════════════════════════════════
// delete_row
// ════════════════════════════════════════════════════════════════════

/// 测试 delete_row：成功删除。
#[test]
fn delete_row_success() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let mut values = HashMap::new();
    values.insert("id".into(), json!(1));
    values.insert("name".into(), json!("x"));
    values.insert("score".into(), json!(50.0));
    table.insert_row(1, values);
    table.flush_buffer();

    assert!(table.delete_row(1));
}

/// 测试 delete_row：不存在的 key 返回 false。
#[test]
fn delete_row_missing_returns_false() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    assert!(!table.delete_row(999));
}

/// 测试 delete_row：先 flush buffer_compact 再删除。
#[test]
fn delete_row_flushes_compact_buffer_first() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    table.insert_compact_row(
        1,
        &[
            CompactValue::I64(1),
            CompactValue::I64(100),
            CompactValue::F64(50.0),
        ],
    );
    assert!(table.delete_row(1), "flush 后应能删除");
}

/// 测试 delete_row：已删除的行再删除返回 false。
#[test]
fn delete_row_already_deleted_returns_false() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let mut values = HashMap::new();
    values.insert("id".into(), json!(1));
    values.insert("name".into(), json!("x"));
    values.insert("score".into(), json!(50.0));
    table.insert_row(1, values);
    table.flush_buffer();

    assert!(table.delete_row(1));
    assert!(!table.delete_row(1), "二次删除应返回 false");
}

// ════════════════════════════════════════════════════════════════════
// 旋转 + key_index 一致性
// ════════════════════════════════════════════════════════════════════

/// 测试 flush_buffer：旋转后 buffer 清空，key_index 建立。
#[test]
fn flush_buffer_rotates_and_indexes() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    for i in 1..=3 {
        let mut values = HashMap::new();
        values.insert("id".into(), json!(i));
        values.insert("name".into(), json!(format!("user{}", i)));
        values.insert("score".into(), json!(i as f64 * 10.0));
        table.insert_row(i, values);
    }
    table.flush_buffer();

    assert!(table.buffer.is_empty(), "flush 后 buffer 应清空");
    assert_eq!(table.blocks.len(), 1);
    assert_eq!(table.key_index.len(), 3);
}

/// 测试 flush_buffer_compact：旋转后 buffer_compact 清空，key_index 建立。
#[test]
fn flush_buffer_compact_rotates_and_indexes() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    for i in 1..=3u64 {
        table.insert_compact_row(
            i as i64,
            &[
                CompactValue::I64(i as i64),
                CompactValue::String("x".into()),
                CompactValue::F64(i as f64),
            ],
        );
    }
    table.flush_buffer_compact();

    assert!(table.buffer_compact.is_empty());
    assert_eq!(table.blocks.len(), 1);
    assert_eq!(table.key_index.len(), 3);
}

/// 测试 flush_buffer 空缓冲区为无操作。
#[test]
fn flush_buffer_empty_is_noop() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    table.flush_buffer();
    assert!(table.blocks.is_empty());
}

/// 测试 flush_buffer_compact 空缓冲区为无操作。
#[test]
fn flush_buffer_compact_empty_is_noop() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    table.flush_buffer_compact();
    assert!(table.blocks.is_empty());
}

/// 测试混合路径：buffer + buffer_compact + blocks 三层共存时 get 正确。
#[test]
fn mixed_paths_get_correct() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);

    let mut v1 = HashMap::new();
    v1.insert("id".into(), json!(1));
    v1.insert("name".into(), json!("block"));
    v1.insert("score".into(), json!(10.0));
    table.insert_row(1, v1);
    table.flush_buffer();

    let mut v2 = HashMap::new();
    v2.insert("id".into(), json!(2));
    v2.insert("name".into(), json!("buffer"));
    v2.insert("score".into(), json!(20.0));
    table.insert_row(2, v2);

    table.insert_compact_row(
        3,
        &[
            CompactValue::I64(3),
            CompactValue::String("compact".into()),
            CompactValue::F64(30.0),
        ],
    );

    assert!(table.get(1).is_some(), "block 中应取到");
    assert!(table.get(2).is_some(), "buffer 中应取到");
    assert!(table.get(3).is_some(), "buffer_compact 中应取到");
    assert!(table.get(4).is_none(), "不存在应返回 None");
}
