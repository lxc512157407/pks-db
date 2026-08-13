#![allow(clippy::cognitive_complexity)]
//! pax_blocks.rs 覆盖率测试 — PaxBlock 列存块单元
//!
//! 对标 src/storage/pax_backend/pax_blocks.rs：
//! - new(num_columns)：构造空块（验证 keys/columns/deleted/row_count/bloom/evicted 初值）
//! - rotate_from_rows(rows, field_names)：行缓冲 → 列存旋转
//!   分支：缺字段 → Null；String 列 → bloom 插入；其他列 → bloom 跳过
//! - scan_rows(field_names)：全列扫描（跳过 deleted、列越界 → CompactValue::Null）
//! - scan_rows_projected(col_indices, proj_fields)：投影扫描
//!   分支：列索引越界 → CompactValue::Null；deleted 跳过
//! - get_row(offset, field_names)：点查
//!   分支：offset ≥ row_count → None；deleted[offset] → None；列越界 → Null
//!
//! 测试策略：每个 pub 方法覆盖正常路径 + 边界 + 错误路径，验证行旋转正确性、
//! 列越界容错、deleted 过滤、投影裁剪、bloom 构建等不变量。

use pks_db::storage::columnar_store::zero_copy::ZeroCopyColumn;
use pks_db::storage::pax_backend::PaxBlock;
use pks_db::storage::pks_backend::CompactValue;
use pks_db::storage::pks_backend::SmallStr;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// 从字符串构造 SmallStr（测试辅助）
fn small(s: &str) -> SmallStr {
    SmallStr::new(s).expect("测试字符串应在 22 字节内")
}

// ═══════════════════════════════════════════════════════════════
// 辅助函数
// ═══════════════════════════════════════════════════════════════

/// 构造一行 (key, HashMap<field, json_value>)
fn row(key: i64, pairs: &[(&str, Value)]) -> (i64, HashMap<String, Value>) {
    let mut m = HashMap::new();
    for (k, v) in pairs {
        m.insert((*k).to_string(), v.clone());
    }
    (key, m)
}

/// 字段名列表
fn fields(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_string()).collect()
}

// ═══════════════════════════════════════════════════════════════
// new(num_columns)
// ═══════════════════════════════════════════════════════════════

/// new(0) 应得到零列空块，bloom=None、evicted=false、row_count=0。
#[test]
fn new_zero_columns_yields_empty_block() {
    let block = PaxBlock::new(0);

    assert_eq!(block.row_count, 0, "新块行数应为 0");
    assert!(block.keys.is_empty(), "keys 应为空");
    assert!(block.columns.is_empty(), "零列时 columns 应为空");
    // deleted 在 new 中预分配 BLOCK_SIZE=1024 个 false
    assert_eq!(block.deleted.len(), 1024, "deleted 应预分配 BLOCK_SIZE");
    assert!(block.deleted.iter().all(|x| !x), "deleted 初值应全为 false");
    assert!(block.bloom.is_none(), "bloom 初值应为 None");
    assert!(!block.evicted, "evicted 初值应为 false");
}

/// new(N) 应得到 N 列空块，每列都是空 ColumnBlock。
#[test]
fn new_multi_columns_yields_empty_column_blocks() {
    let block = PaxBlock::new(3);

    assert_eq!(block.columns.len(), 3, "应有 3 个 ColumnBlock");
    for (i, col) in block.columns.iter().enumerate() {
        assert_eq!(col.row_count, 0, "列 {} 的 row_count 应为 0", i);
        assert!(col.data.is_empty(), "列 {} 的 data 应为空", i);
        assert!(col.zone_map.is_none(), "列 {} 的 zone_map 应为 None", i);
    }
}

// ═══════════════════════════════════════════════════════════════
// rotate_from_rows
// ═══════════════════════════════════════════════════════════════

/// rotate_from_rows 多行多列应正确填充 keys、deleted、columns.data、zone_map、bloom。
#[test]
fn rotate_from_rows_populates_keys_and_columns() {
    let rows = vec![
        row(10, &[("id", json!(10)), ("name", json!("alice"))]),
        row(20, &[("id", json!(20)), ("name", json!("bob"))]),
    ];
    let names = fields(&["id", "name"]);

    let block = PaxBlock::rotate_from_rows(&rows, &names);

    assert_eq!(block.row_count, 2);
    assert_eq!(block.keys, vec![10, 20]);
    assert_eq!(block.deleted, vec![false, false]);
    // id 列
    assert_eq!(block.columns[0].row_count, 2);
    assert_eq!(block.columns[0].as_i64_slice().unwrap()[0], 10);
    assert_eq!(block.columns[0].as_i64_slice().unwrap()[1], 20);
    assert_eq!(block.columns[0].null_bitmap, vec![false, false]);
    assert!(block.columns[0].zone_map.is_some(), "id 列应有 zone_map");
    // name 列（String）
    assert_eq!(block.columns[1].row_count, 2);
    assert_eq!(
        block.columns[1]
            .as_str_buffer()
            .unwrap()
            .get_str(0)
            .unwrap(),
        "alice"
    );
    assert_eq!(
        block.columns[1]
            .as_str_buffer()
            .unwrap()
            .get_str(1)
            .unwrap(),
        "bob"
    );
    assert!(block.columns[1].zone_map.is_some(), "name 列应有 zone_map");
    // bloom 应被构建（至少 1 个 String 列）
    assert!(block.bloom.is_some(), "rotate 后 bloom 应为 Some");
}

/// rotate_from_rows 在字段缺失时应填 Null 并置 null_bitmap=true。
#[test]
fn rotate_from_rows_missing_field_becomes_null() {
    let rows = vec![
        row(1, &[("a", json!(100))]), // 缺 b
        row(2, &[("b", json!("x"))]), // 缺 a
    ];
    let names = fields(&["a", "b"]);

    let block = PaxBlock::rotate_from_rows(&rows, &names);

    // 列 a：第 0 行 Int64(100)，第 1 行 Null
    assert_eq!(block.columns[0].as_i64_slice().unwrap()[0], 100);
    assert!(block.columns[0].null_bitmap[1]);
    assert_eq!(block.columns[0].null_bitmap, vec![false, true]);
    // 列 b：第 0 行 Null，第 1 行 String("x")
    assert!(block.columns[1].null_bitmap[0]);
    assert_eq!(
        block.columns[1]
            .as_str_buffer()
            .unwrap()
            .get_str(1)
            .unwrap(),
        "x"
    );
    assert_eq!(block.columns[1].null_bitmap, vec![true, false]);
}

/// rotate_from_rows 空行集应得到 row_count=0 但仍构建 bloom（即使为空）。
#[test]
fn rotate_from_rows_empty_rows_yields_zero_row_block() {
    let rows: Vec<(i64, HashMap<String, Value>)> = vec![];
    let names = fields(&["x"]);

    let block = PaxBlock::rotate_from_rows(&rows, &names);

    assert_eq!(block.row_count, 0);
    assert!(block.keys.is_empty());
    assert!(block.deleted.is_empty(), "空行集 deleted 应为空 vec");
    // bloom 总是被 Some(FieldBloomFilters::new())
    assert!(block.bloom.is_some(), "空行集仍应构建 bloom");
    // 列存在但 data 为空
    assert_eq!(block.columns.len(), 1);
    assert!(block.columns[0].data.is_empty());
}

/// rotate_from_rows 含 Bool/Float64 等非 String 类型不应 panic 且 bloom 仍构建。
#[test]
fn rotate_from_rows_handles_mixed_types_without_bloom_insert() {
    let rows = vec![
        row(
            1,
            &[
                ("flag", json!(true)),
                ("score", json!(9.5)),
                ("name", json!("n1")),
            ],
        ),
        row(
            2,
            &[
                ("flag", json!(false)),
                ("score", json!(8.0)),
                ("name", json!("n2")),
            ],
        ),
    ];
    let names = fields(&["flag", "score", "name"]);

    let block = PaxBlock::rotate_from_rows(&rows, &names);

    assert!(block.columns[0].as_bool_slice().unwrap()[0]);
    assert!(!block.columns[0].as_bool_slice().unwrap()[1]);
    assert_eq!(block.columns[1].as_f64_slice().unwrap()[0], 9.5);
    assert_eq!(block.columns[1].as_f64_slice().unwrap()[1], 8.0);
    // bloom 因 name 列 String 而构建
    assert!(block.bloom.is_some());
}

// ═══════════════════════════════════════════════════════════════
// scan_rows
// ═══════════════════════════════════════════════════════════════

/// scan_rows 应返回所有未删除行，按 columns 顺序组装 CompactValue。
#[test]
fn scan_rows_returns_all_non_deleted_rows() {
    let rows = vec![
        row(1, &[("id", json!(1)), ("name", json!("a"))]),
        row(2, &[("id", json!(2)), ("name", json!("b"))]),
        row(3, &[("id", json!(3)), ("name", json!("c"))]),
    ];
    let names = fields(&["id", "name"]);
    let block = PaxBlock::rotate_from_rows(&rows, &names);

    let out = block.scan_rows(&names);

    assert_eq!(out.len(), 3);
    assert_eq!(out[0].key, 1);
    assert_eq!(out[0].values.len(), 2);
    assert_eq!(out[0].values[0], CompactValue::I64(1));
    assert_eq!(out[0].values[1], CompactValue::SmallStr(small("a")));
    assert_eq!(out[2].key, 3);
}

/// scan_rows 应跳过 deleted 标记的行。
#[test]
fn scan_rows_skips_deleted_rows() {
    let rows = vec![
        row(1, &[("v", json!(10))]),
        row(2, &[("v", json!(20))]),
        row(3, &[("v", json!(30))]),
    ];
    let names = fields(&["v"]);
    let mut block = PaxBlock::rotate_from_rows(&rows, &names);
    // 标记第 1 行（offset=1, key=2）为已删除
    block.deleted[1] = true;

    let out = block.scan_rows(&names);

    assert_eq!(out.len(), 2, "应只返回 2 行（跳过 deleted）");
    assert_eq!(out[0].key, 1);
    assert_eq!(out[1].key, 3);
}

/// scan_rows 在字段名多于实际列数时，多余列应返回 CompactValue::Null（col_idx 越界分支）。
#[test]
fn scan_rows_extra_field_names_become_null() {
    let rows = vec![row(1, &[("a", json!(5))])];
    let names_actual = fields(&["a"]);
    let block = PaxBlock::rotate_from_rows(&rows, &names_actual);
    // 故意请求多于实际列的字段名
    let scan_names = fields(&["a", "b", "c"]);

    let out = block.scan_rows(&scan_names);

    assert_eq!(out.len(), 1);
    assert_eq!(out[0].values.len(), 3);
    assert_eq!(out[0].values[0], CompactValue::I64(5));
    assert_eq!(out[0].values[1], CompactValue::Null, "越界列应为 Null");
    assert_eq!(out[0].values[2], CompactValue::Null, "越界列应为 Null");
}

/// scan_rows 在空块上应返回空 Vec。
#[test]
fn scan_rows_empty_block_returns_empty() {
    let block = PaxBlock::new(2);
    let names = fields(&["a", "b"]);

    let out = block.scan_rows(&names);

    assert!(out.is_empty());
}

// ═══════════════════════════════════════════════════════════════
// scan_rows_projected
// ═══════════════════════════════════════════════════════════════

/// scan_rows_projected 只返回指定的列子集，保持 col_indices 顺序。
#[test]
fn scan_rows_projected_returns_selected_columns_in_order() {
    let rows = vec![row(
        1,
        &[("a", json!(1)), ("b", json!("x")), ("c", json!(true))],
    )];
    let names = fields(&["a", "b", "c"]);
    let block = PaxBlock::rotate_from_rows(&rows, &names);

    // 投影：c, a（倒序）
    let proj_names = fields(&["c", "a"]);
    let out = block.scan_rows_projected(&[2, 0], &proj_names);

    assert_eq!(out.len(), 1);
    assert_eq!(out[0].key, 1);
    assert_eq!(out[0].values.len(), 2);
    assert_eq!(
        out[0].values[0],
        CompactValue::Bool(true),
        "第一投影列应为 c"
    );
    assert_eq!(out[0].values[1], CompactValue::I64(1), "第二投影列应为 a");
}

/// scan_rows_projected 应跳过 deleted 行。
#[test]
fn scan_rows_projected_skips_deleted_rows() {
    let rows = vec![row(10, &[("a", json!(1))]), row(20, &[("a", json!(2))])];
    let names = fields(&["a"]);
    let mut block = PaxBlock::rotate_from_rows(&rows, &names);
    block.deleted[0] = true;

    let proj_names = fields(&["a"]);
    let out = block.scan_rows_projected(&[0], &proj_names);

    assert_eq!(out.len(), 1);
    assert_eq!(out[0].key, 20);
}

/// scan_rows_projected 越界列索引应返回 CompactValue::Null。
#[test]
fn scan_rows_projected_out_of_range_index_becomes_null() {
    let rows = vec![row(1, &[("a", json!(1))])];
    let names = fields(&["a"]);
    let block = PaxBlock::rotate_from_rows(&rows, &names);

    // 索引 5 越界（只有 1 列）
    let proj_names = fields(&["a", "ghost"]);
    let out = block.scan_rows_projected(&[0, 5], &proj_names);

    assert_eq!(out.len(), 1);
    assert_eq!(out[0].values[0], CompactValue::I64(1));
    assert_eq!(out[0].values[1], CompactValue::Null, "越界索引应返回 Null");
}

/// scan_rows_projected 空投影（col_indices=[]）应返回行键但零列值。
#[test]
fn scan_rows_projected_empty_indices_returns_keys_only() {
    let rows = vec![
        row(7, &[("a", json!(1)), ("b", json!(2))]),
        row(8, &[("a", json!(3)), ("b", json!(4))]),
    ];
    let names = fields(&["a", "b"]);
    let block = PaxBlock::rotate_from_rows(&rows, &names);

    let out = block.scan_rows_projected(&[], &[]);

    assert_eq!(out.len(), 2);
    assert_eq!(out[0].key, 7);
    assert!(out[0].values.is_empty(), "空投影 values 应为空");
    assert_eq!(out[1].key, 8);
}

// ═══════════════════════════════════════════════════════════════
// get_row
// ═══════════════════════════════════════════════════════════════

/// get_row 在有效 offset 上应返回对应行。
#[test]
fn get_row_valid_offset_returns_some() {
    let rows = vec![
        row(100, &[("id", json!(100)), ("name", json!("hello"))]),
        row(200, &[("id", json!(200)), ("name", json!("world"))]),
    ];
    let names = fields(&["id", "name"]);
    let block = PaxBlock::rotate_from_rows(&rows, &names);

    let r0 = block
        .get_row(0, &Arc::new(names.clone()))
        .expect("offset 0 应返回 Some");
    let r1 = block
        .get_row(1, &Arc::new(names.clone()))
        .expect("offset 1 应返回 Some");

    assert_eq!(r0.key, 100);
    assert_eq!(r0.values[0], CompactValue::I64(100));
    assert_eq!(r0.values[1], CompactValue::SmallStr(small("hello")));
    assert_eq!(r1.key, 200);
    assert_eq!(r1.values[1], CompactValue::SmallStr(small("world")));
}

/// get_row 在 offset ≥ row_count 时应返回 None。
#[test]
fn get_row_offset_out_of_range_returns_none() {
    let rows = vec![row(1, &[("a", json!(1))])];
    let names = fields(&["a"]);
    let block = PaxBlock::rotate_from_rows(&rows, &names);

    assert!(block.get_row(0, &Arc::new(names.clone())).is_some());
    assert!(
        block.get_row(1, &Arc::new(names.clone())).is_none(),
        "offset == row_count 应为 None"
    );
    assert!(
        block
            .get_row(usize::MAX, &Arc::new(names.clone()))
            .is_none(),
        "极大 offset 应为 None"
    );
}

/// get_row 在 deleted[offset] = true 时应返回 None。
#[test]
fn get_row_deleted_offset_returns_none() {
    let rows = vec![row(1, &[("a", json!(1))]), row(2, &[("a", json!(2))])];
    let names = fields(&["a"]);
    let mut block = PaxBlock::rotate_from_rows(&rows, &names);
    block.deleted[0] = true;

    assert!(
        block.get_row(0, &Arc::new(names.clone())).is_none(),
        "已删除 offset 应返回 None"
    );
    assert!(
        block.get_row(1, &Arc::new(names.clone())).is_some(),
        "未删除 offset 应返回 Some"
    );
}

/// get_row 在 field_names 多于实际列时，多余列返回 CompactValue::Null。
#[test]
fn get_row_extra_fields_become_null() {
    let rows = vec![row(1, &[("a", json!(42))])];
    let names = fields(&["a"]);
    let block = PaxBlock::rotate_from_rows(&rows, &names);
    let extra = fields(&["a", "b", "c"]);

    let r = block
        .get_row(0, &Arc::new(extra.clone()))
        .expect("应返回 Some");
    assert_eq!(r.values.len(), 3);
    assert_eq!(r.values[0], CompactValue::I64(42));
    assert_eq!(r.values[1], CompactValue::Null);
    assert_eq!(r.values[2], CompactValue::Null);
}

// ═══════════════════════════════════════════════════════════════
// 不变量：scan_rows 与 scan_rows_projected(全集) 一致
// ═══════════════════════════════════════════════════════════════

/// 同一块用 scan_rows 与 scan_rows_projected(全部列索引) 应返回相同结果。
#[test]
fn scan_rows_and_projected_full_set_are_consistent() {
    let rows = vec![
        row(1, &[("a", json!(1)), ("b", json!("x"))]),
        row(2, &[("a", json!(2)), ("b", json!("y"))]),
    ];
    let names = fields(&["a", "b"]);
    let block = PaxBlock::rotate_from_rows(&rows, &names);

    let full = block.scan_rows(&names);
    let proj = block.scan_rows_projected(&[0, 1], &names);

    assert_eq!(full.len(), proj.len());
    for (f, p) in full.iter().zip(proj.iter()) {
        assert_eq!(f.key, p.key);
        assert_eq!(f.values.len(), p.values.len());
        for i in 0..f.values.len() {
            // 用 Debug 比较避免 SmallStr vs String 等价但不相等
            assert_eq!(format!("{:?}", f.values[i]), format!("{:?}", p.values[i]));
        }
    }
}
