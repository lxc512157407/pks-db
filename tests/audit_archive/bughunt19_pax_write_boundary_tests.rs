//! 🐛 ROUND-BugHunt-19: storage/pax_backend/pax_table_write.rs 深度边界测试
//!
//! **测试目标**: 发现 PAX 表写入缓冲和旋转的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - flush_buffer_compact 的边界情况
//! - flush_buffer 的边界情况
//! - 空 buffer
//! - 单行 buffer
//! - 超大键值
//! - null 值
//! - 特殊字符和 Unicode
//! - 字段数不匹配
//! - 重复 flush
//! - 频繁 flush

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::pax_backend::PaxTable;
use pks_db::storage::pks_backend::{CompactValue, SmallStr};
use serde_json::json;
use std::collections::HashMap;

// 创建测试用的 PaxTable
fn create_test_table(field_count: usize) -> PaxTable {
    let fields: Vec<FieldDef> = (0..field_count)
        .map(|i| FieldDef {
            name: format!("field_{}", i),
            field_type: FieldType::String,
            primary_key: i == 0,
            nullable: true,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

        })
        .collect();

    let entity = EntityDef {
        table_name: "test_table".to_string(),
        cluster_by: None,
        fields,
        relations: HashMap::new(),
        ..Default::default()
    };

    PaxTable::new(&entity)
}

#[test]
fn bug_19_1001_flush_empty_buffer_compact() {
    // BUG-19-1001: flush 空 buffer_compact
    // 测试目标：验证系统对空 buffer flush 的处理能力
    let mut table = create_test_table(2);

    // Buffer 是空的
    assert_eq!(table.buffer_compact.len(), 0);

    // Flush 不应该 panic
    table.flush_buffer_compact();

    // 应该没有新块
    assert_eq!(table.blocks.len(), 0);
}

#[test]
fn bug_19_1002_flush_empty_buffer() {
    // BUG-19-1002: flush 空 buffer（JSON 路径）
    // 测试目标：验证系统对空 buffer flush 的处理能力
    let mut table = create_test_table(2);

    // Buffer 是空的
    assert_eq!(table.buffer.len(), 0);

    // Flush 不应该 panic
    table.flush_buffer();

    // 应该没有新块
    assert_eq!(table.blocks.len(), 0);
}

#[test]
fn bug_19_1003_flush_single_row_compact() {
    // BUG-19-1003: flush 单行 buffer_compact
    // 测试目标：验证系统对单行 flush 的处理能力
    let mut table = create_test_table(2);

    let values = vec![
        CompactValue::SmallStr(SmallStr::new("value1").unwrap()),
        CompactValue::I64(42),
    ];
    table.insert_compact_row(1, &values);

    assert_eq!(table.buffer_compact.len(), 1);

    // Flush
    table.flush_buffer_compact();

    // 应该有一个块
    assert_eq!(table.blocks.len(), 1);
    assert_eq!(table.blocks[0].row_count, 1);

    // Buffer 应该被清空
    assert_eq!(table.buffer_compact.len(), 0);
}

#[test]
fn bug_19_1004_flush_single_row_buffer() {
    // BUG-19-1004: flush 单行 buffer（JSON 路径）
    // 测试目标：验证系统对单行 flush 的处理能力
    let mut table = create_test_table(2);

    let mut values = HashMap::new();
    values.insert("field_0".to_string(), json!("value1"));
    values.insert("field_1".to_string(), json!(42));
    table.insert_row(1, values);

    assert_eq!(table.buffer.len(), 1);

    // Flush
    table.flush_buffer();

    // 应该有一个块
    assert_eq!(table.blocks.len(), 1);
    assert_eq!(table.blocks[0].row_count, 1);

    // Buffer 应该被清空
    assert_eq!(table.buffer.len(), 0);
}

#[test]
fn bug_19_1005_flush_multiple_rows_compact() {
    // BUG-19-1005: flush 多行 buffer_compact
    // 测试目标：验证系统对多行 flush 的处理能力
    let mut table = create_test_table(2);

    for i in 0..10 {
        let values = vec![
            CompactValue::SmallStr(SmallStr::new(&format!("value{}", i)).unwrap()),
            CompactValue::I64(i),
        ];
        table.insert_compact_row(i, &values);
    }

    assert_eq!(table.buffer_compact.len(), 10);

    // Flush
    table.flush_buffer_compact();

    // 应该有一个块
    assert_eq!(table.blocks.len(), 1);
    assert_eq!(table.blocks[0].row_count, 10);

    // Buffer 应该被清空
    assert_eq!(table.buffer_compact.len(), 0);
}

#[test]
fn bug_19_1006_flush_multiple_rows_buffer() {
    // BUG-19-1006: flush 多行 buffer（JSON 路径）
    // 测试目标：验证系统对多行 flush 的处理能力
    let mut table = create_test_table(2);

    for i in 0..10 {
        let mut values = HashMap::new();
        values.insert("field_0".to_string(), json!(format!("value{}", i)));
        values.insert("field_1".to_string(), json!(i));
        table.insert_row(i, values);
    }

    assert_eq!(table.buffer.len(), 10);

    // Flush
    table.flush_buffer();

    // 应该有一个块
    assert_eq!(table.blocks.len(), 1);
    assert_eq!(table.blocks[0].row_count, 10);

    // Buffer 应该被清空
    assert_eq!(table.buffer.len(), 0);
}

#[test]
fn bug_19_1007_flush_with_null_values_compact() {
    // BUG-19-1007: flush 包含 null 值的 buffer_compact
    // 测试目标：验证系统对 null 值的处理能力
    let mut table = create_test_table(2);

    let values = vec![
        CompactValue::SmallStr(SmallStr::new("value1").unwrap()),
        CompactValue::Null,
    ];
    table.insert_compact_row(1, &values);

    table.flush_buffer_compact();

    assert_eq!(table.blocks.len(), 1);
    assert_eq!(table.blocks[0].row_count, 1);
}

#[test]
fn bug_19_1008_flush_with_null_values_buffer() {
    // BUG-19-1008: flush 包含 null 值的 buffer
    // 测试目标：验证系统对 null 值的处理能力
    let mut table = create_test_table(2);

    let mut values = HashMap::new();
    values.insert("field_0".to_string(), json!("value1"));
    values.insert("field_1".to_string(), json!(null));
    table.insert_row(1, values);

    table.flush_buffer();

    assert_eq!(table.blocks.len(), 1);
    assert_eq!(table.blocks[0].row_count, 1);
}

#[test]
fn bug_19_1009_flush_with_unicode_compact() {
    // BUG-19-1009: flush 包含 Unicode 的 buffer_compact
    // 测试目标：验证系统对 Unicode 的处理能力
    let mut table = create_test_table(2);

    let values = vec![
        CompactValue::SmallStr(SmallStr::new("表名テーブル名").unwrap()),
        CompactValue::SmallStr(SmallStr::new("😀🚀💫").unwrap()),
    ];
    table.insert_compact_row(1, &values);

    table.flush_buffer_compact();

    assert_eq!(table.blocks.len(), 1);
    assert_eq!(table.blocks[0].row_count, 1);
}

#[test]
fn bug_19_1010_flush_with_unicode_buffer() {
    // BUG-19-1010: flush 包含 Unicode 的 buffer
    // 测试目标：验证系统对 Unicode 的处理能力
    let mut table = create_test_table(2);

    let mut values = HashMap::new();
    values.insert("field_0".to_string(), json!("表名テーブル名"));
    values.insert("field_1".to_string(), json!("😀🚀💫"));
    table.insert_row(1, values);

    table.flush_buffer();

    assert_eq!(table.blocks.len(), 1);
    assert_eq!(table.blocks[0].row_count, 1);
}

#[test]
fn bug_19_1011_flush_with_zero_key_compact() {
    // BUG-19-1011: flush 包含零键的 buffer_compact
    // 测试目标：验证系统对零键的处理能力
    let mut table = create_test_table(2);

    let values = vec![
        CompactValue::SmallStr(SmallStr::new("value").unwrap()),
        CompactValue::I64(0),
    ];
    table.insert_compact_row(0, &values);

    table.flush_buffer_compact();

    assert_eq!(table.blocks.len(), 1);

    // 验证键索引
    assert!(table.key_index.get(0).is_some());
}

#[test]
fn bug_19_1012_flush_with_negative_key_compact() {
    // BUG-19-1012: flush 包含负数键的 buffer_compact
    // 测试目标：验证系统对负数键的处理能力
    let mut table = create_test_table(2);

    let values = vec![
        CompactValue::SmallStr(SmallStr::new("value").unwrap()),
        CompactValue::I64(-1),
    ];
    table.insert_compact_row(-1, &values);

    table.flush_buffer_compact();

    assert_eq!(table.blocks.len(), 1);

    // 验证键索引
    assert!(table.key_index.get(-1).is_some());
}

#[test]
fn bug_19_1013_flush_with_max_key_compact() {
    // BUG-19-1013: flush 包含 i64::MAX 键的 buffer_compact
    // 测试目标：验证系统对最大键的处理能力
    let mut table = create_test_table(2);

    let values = vec![
        CompactValue::SmallStr(SmallStr::new("max").unwrap()),
        CompactValue::I64(i64::MAX),
    ];
    table.insert_compact_row(i64::MAX, &values);

    table.flush_buffer_compact();

    assert_eq!(table.blocks.len(), 1);

    // 验证键索引
    assert!(table.key_index.get(i64::MAX).is_some());
}

#[test]
fn bug_19_1014_flush_with_min_key_compact() {
    // BUG-19-1014: flush 包含 i64::MIN 键的 buffer_compact
    // 测试目标：验证系统对最小键的处理能力
    let mut table = create_test_table(2);

    let values = vec![
        CompactValue::SmallStr(SmallStr::new("min").unwrap()),
        CompactValue::I64(i64::MIN),
    ];
    table.insert_compact_row(i64::MIN, &values);

    table.flush_buffer_compact();

    assert_eq!(table.blocks.len(), 1);

    // 验证键索引
    assert!(table.key_index.get(i64::MIN).is_some());
}

#[test]
fn bug_19_1015_flush_empty_schema_compact() {
    // BUG-19-1015: flush 空 schema 的 buffer_compact
    // 测试目标：验证系统对空 schema flush 的处理能力
    let mut table = create_test_table(0);

    // 插入空值
    let values: Vec<CompactValue> = vec![];
    table.insert_compact_row(1, &values);

    // Flush 不应该 panic
    table.flush_buffer_compact();

    assert_eq!(table.blocks.len(), 1);
}

#[test]
fn bug_19_1016_flush_column_mismatch_compact() {
    // BUG-19-1016: flush 字段数不匹配的 buffer_compact
    // 测试目标：验证系统对字段数不匹配的处理能力
    let mut table = create_test_table(2);

    // 插入比 schema 更多字段的值
    let values = vec![
        CompactValue::SmallStr(SmallStr::new("v1").unwrap()),
        CompactValue::I64(2),
        CompactValue::I64(3), // 额外字段
        CompactValue::I64(4), // 额外字段
    ];
    table.insert_compact_row(1, &values);

    // Flush 不应该 panic
    table.flush_buffer_compact();

    assert_eq!(table.blocks.len(), 1);
}

#[test]
fn bug_19_1017_flush_column_mismatch_buffer() {
    // BUG-19-1017: flush 字段数不匹配的 buffer
    // 测试目标：验证系统对字段数不匹配的处理能力
    let mut table = create_test_table(2);

    let mut values = HashMap::new();
    values.insert("field_0".to_string(), json!("v1"));
    values.insert("field_1".to_string(), json!(2));
    values.insert("extra_field".to_string(), json!(3)); // 额外字段
    table.insert_row(1, values);

    // Flush 不应该 panic
    table.flush_buffer();

    assert_eq!(table.blocks.len(), 1);
}

#[test]
fn bug_19_1018_flush_with_very_long_string_compact() {
    // BUG-19-1018: flush 包含超长字符串的 buffer_compact
    // 测试目标：验证系统对超长字符串的处理能力
    let mut table = create_test_table(2);

    let long_string = "a".repeat(10000);
    let values = vec![
        CompactValue::String(long_string.clone()),
        CompactValue::I64(42),
    ];
    table.insert_compact_row(1, &values);

    table.flush_buffer_compact();

    assert_eq!(table.blocks.len(), 1);
}

#[test]
fn bug_19_1019_flush_with_very_long_string_buffer() {
    // BUG-19-1019: flush 包含超长字符串的 buffer
    // 测试目标：验证系统对超长字符串的处理能力
    let mut table = create_test_table(2);

    let long_string = "a".repeat(10000);
    let mut values = HashMap::new();
    values.insert("field_0".to_string(), json!(long_string));
    values.insert("field_1".to_string(), json!(42));
    table.insert_row(1, values);

    table.flush_buffer();

    assert_eq!(table.blocks.len(), 1);
}

#[test]
fn bug_19_1020_double_flush_compact() {
    // BUG-19-1020: 双重 flush buffer_compact
    // 测试目标：验证系统对重复 flush 的处理能力
    let mut table = create_test_table(2);

    let values = vec![
        CompactValue::SmallStr(SmallStr::new("value").unwrap()),
        CompactValue::I64(42),
    ];
    table.insert_compact_row(1, &values);

    table.flush_buffer_compact();

    // 再次 flush（buffer 已经是空的）
    table.flush_buffer_compact();

    // 应该仍然只有一个块
    assert_eq!(table.blocks.len(), 1);
    assert_eq!(table.buffer_compact.len(), 0);
}

#[test]
fn bug_19_1021_double_flush_buffer() {
    // BUG-19-1021: 双重 flush buffer
    // 测试目标：验证系统对重复 flush 的处理能力
    let mut table = create_test_table(2);

    let mut values = HashMap::new();
    values.insert("field_0".to_string(), json!("value"));
    values.insert("field_1".to_string(), json!(42));
    table.insert_row(1, values);

    table.flush_buffer();

    // 再次 flush（buffer 已经是空的）
    table.flush_buffer();

    // 应该仍然只有一个块
    assert_eq!(table.blocks.len(), 1);
    assert_eq!(table.buffer.len(), 0);
}

#[test]
fn bug_19_1022_alternating_flush_compact() {
    // BUG-19-1022: 交替 flush compact 和 buffer
    // 测试目标：验证系统对交替 flush 的处理能力
    let mut table = create_test_table(2);

    // 插入 compact 行
    let values1 = vec![
        CompactValue::SmallStr(SmallStr::new("compact").unwrap()),
        CompactValue::I64(1),
    ];
    table.insert_compact_row(1, &values1);

    table.flush_buffer_compact();

    // 插入 JSON 行
    let mut values2 = HashMap::new();
    values2.insert("field_0".to_string(), json!("json"));
    values2.insert("field_1".to_string(), json!(2));
    table.insert_row(2, values2);

    table.flush_buffer();

    // 应该有两个块
    assert_eq!(table.blocks.len(), 2);
}

#[test]
fn bug_19_1023_flush_with_all_null_compact() {
    // BUG-19-1023: flush 全 null 值的 buffer_compact
    // 测试目标：验证系统对全 null 值的处理能力
    let mut table = create_test_table(3);

    let values = vec![CompactValue::Null, CompactValue::Null, CompactValue::Null];
    table.insert_compact_row(1, &values);

    table.flush_buffer_compact();

    assert_eq!(table.blocks.len(), 1);

    // 验证 null bitmap
    let block = &table.blocks[0];
    for col in &block.columns {
        assert!(col.null_bitmap[0]); // 应该都是 null
    }
}

#[test]
fn bug_19_1024_flush_with_all_null_buffer() {
    // BUG-19-1024: flush 全 null 值的 buffer
    // 测试目标：验证系统对全 null 值的处理能力
    let mut table = create_test_table(3);

    let mut values = HashMap::new();
    values.insert("field_0".to_string(), json!(null));
    values.insert("field_1".to_string(), json!(null));
    values.insert("field_2".to_string(), json!(null));
    table.insert_row(1, values);

    table.flush_buffer();

    assert_eq!(table.blocks.len(), 1);

    // 验证 null bitmap
    let block = &table.blocks[0];
    for col in &block.columns {
        assert!(col.null_bitmap[0]); // 应该都是 null
    }
}

#[test]
fn bug_19_1025_flush_preserves_order_compact() {
    // BUG-19-1025: flush 保留插入顺序（buffer_compact）
    // 测试目标：验证 flush 后的键顺序
    let mut table = create_test_table(2);

    for i in 0..10 {
        let values = vec![
            CompactValue::SmallStr(SmallStr::new(&format!("v{}", i)).unwrap()),
            CompactValue::I64(i),
        ];
        table.insert_compact_row(i * 10, &values); // 0, 10, 20, ...
    }

    table.flush_buffer_compact();

    let block = &table.blocks[0];
    // 验证键的顺序与插入顺序一致
    assert_eq!(block.keys[0], 0);
    assert_eq!(block.keys[1], 10);
    assert_eq!(block.keys[2], 20);
}

#[test]
fn bug_19_1026_flush_preserves_order_buffer() {
    // BUG-19-1026: flush 保留插入顺序（buffer）
    // 测试目标：验证 flush 后的键顺序
    let mut table = create_test_table(2);

    for i in 0..10 {
        let mut values = HashMap::new();
        values.insert("field_0".to_string(), json!(format!("v{}", i)));
        values.insert("field_1".to_string(), json!(i));
        table.insert_row(i * 10, values); // 0, 10, 20, ...
    }

    table.flush_buffer();

    let block = &table.blocks[0];
    // 验证键的顺序与插入顺序一致
    assert_eq!(block.keys[0], 0);
    assert_eq!(block.keys[1], 10);
    assert_eq!(block.keys[2], 20);
}

#[test]
fn bug_19_1027_flush_with_mixed_types_compact() {
    // BUG-19-1027: flush 包含混合类型的 buffer_compact
    // 测试目标：验证系统对混合类型的处理能力
    let mut table = create_test_table(5);

    let values = vec![
        CompactValue::SmallStr(SmallStr::new("string").unwrap()),
        CompactValue::I64(42),
        CompactValue::U64(99),
        CompactValue::F64(std::f64::consts::PI),
        CompactValue::Bool(true),
    ];
    table.insert_compact_row(1, &values);

    table.flush_buffer_compact();

    assert_eq!(table.blocks.len(), 1);
}

#[test]
fn bug_19_1028_flush_updates_key_index_compact() {
    // BUG-19-1028: flush 更新键索引（buffer_compact）
    // 测试目标：验证 flush 后键索引的正确性
    let mut table = create_test_table(2);

    let values = vec![
        CompactValue::SmallStr(SmallStr::new("value").unwrap()),
        CompactValue::I64(42),
    ];
    table.insert_compact_row(123, &values);

    table.flush_buffer_compact();

    // 验证键索引
    let location = table.key_index.get(123);
    assert!(location.is_some());

    let (block_idx, offset) = location.unwrap();
    assert_eq!(block_idx, 0);
    assert_eq!(offset, 0);
}

#[test]
fn bug_19_1029_flush_updates_total_rows_compact() {
    // BUG-19-1029: flush 更新 total_rows（buffer_compact）
    // 测试目标：验证 flush 后 total_rows 的正确性
    let mut table = create_test_table(2);

    for i in 0..5 {
        let values = vec![
            CompactValue::SmallStr(SmallStr::new(&format!("v{}", i)).unwrap()),
            CompactValue::I64(i),
        ];
        table.insert_compact_row(i, &values);
    }

    table.flush_buffer_compact();

    // total_rows 应该等于 flush 的行数
    assert_eq!(table.total_rows, 5);
}

#[test]
fn bug_19_1030_flush_with_special_chars_buffer() {
    // BUG-19-1030: flush 包含特殊字符的 buffer
    // 测试目标：验证系统对特殊字符的处理能力
    let mut table = create_test_table(2);

    let mut values = HashMap::new();
    values.insert("field_0".to_string(), json!("value;DROP TABLE"));
    values.insert("field_1".to_string(), json!("value/slashes\\backslashes"));
    table.insert_row(1, values);

    table.flush_buffer();

    assert_eq!(table.blocks.len(), 1);
}
