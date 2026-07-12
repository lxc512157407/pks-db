//! pax_scan_filter.rs 覆盖率测试 — scan_filtered 内部子函数
//!
//! 对标 src/storage/pax_backend/pax_scan_filter.rs：
//! - aeris_candidate_blocks：Aeris Filter 候选块筛选
//! - precompute_filter_cols：过滤字段→列索引映射
//! - bloom_rejects_block：布隆过滤器快速排除
//! - assemble_row_values：行值组装
//! - simd_scan_block：SIMD 向量化过滤（单 Int64 条件）
//! - scalar_scan_block：标量回退过滤（多条件/非 Int64）
//! - scan_single_block：单块扫描编排
//! - scan_buffer_filtered：缓冲区过滤扫描
//!
//! 所有方法为 pub(super)/private，通过 scan_filtered() public API 间接覆盖。
//! 关键：需要 1024+ 行触发 buffer→block 旋转，才能覆盖块级扫描路径。

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::pax_backend::PaxTable;
use serde_json::{Value, json};
use std::collections::HashMap;

fn make_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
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
                name: "status".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
    }
}

fn make_user(key: i64) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), json!(key));
    m.insert("name".into(), json!(format!("user_{key}")));
    m.insert("age".into(), json!(20 + key % 50));
    m.insert("status".into(), json!("active"));
    m
}

/// 辅助：填充 1024 行到块（触发旋转），可选追加缓冲区行。
fn fill_blocks(table: &mut PaxTable, n_blocks: i64) {
    for i in 0..(n_blocks * 1024) {
        table.insert_row(i, make_user(i));
    }
}

// ═══════════════════════════════════════════════════════════════
// SIMD 路径 — 单 Int64 过滤条件 + 块数据
// ═══════════════════════════════════════════════════════════════

/// 单 Int64 过滤（age=21）触发 SIMD 向量化路径。
#[test]
fn scan_filtered_simd_single_int64_match() {
    let mut table = PaxTable::new(&make_entity());
    fill_blocks(&mut table, 1);

    let mut filters = HashMap::new();
    filters.insert("age".into(), json!(21));
    let rows = table.scan_filtered(&filters);
    assert!(!rows.is_empty(), "age=21 应有匹配行（SIMD 路径）");
}

/// 单 Int64 过滤（id=500）精确匹配。
#[test]
fn scan_filtered_simd_by_id() {
    let mut table = PaxTable::new(&make_entity());
    fill_blocks(&mut table, 1);

    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(500));
    let rows = table.scan_filtered(&filters);
    assert_eq!(rows.len(), 1, "id=500 应精确匹配 1 行");
    assert_eq!(rows[0].key, 500);
}

/// 单 Int64 过滤无匹配值。
#[test]
fn scan_filtered_simd_no_match() {
    let mut table = PaxTable::new(&make_entity());
    fill_blocks(&mut table, 1);

    let mut filters = HashMap::new();
    filters.insert("age".into(), json!(99999));
    let rows = table.scan_filtered(&filters);
    assert_eq!(rows.len(), 0, "age=99999 无匹配");
}

// ═══════════════════════════════════════════════════════════════
// 标量路径 — String/多条件过滤 + 块数据
// ═══════════════════════════════════════════════════════════════

/// String 过滤触发标量回退路径。
#[test]
fn scan_filtered_scalar_string_match() {
    let mut table = PaxTable::new(&make_entity());
    fill_blocks(&mut table, 1);

    let mut filters = HashMap::new();
    filters.insert("status".into(), json!("active"));
    let rows = table.scan_filtered(&filters);
    assert_eq!(rows.len(), 1024, "全部 status=active（标量路径）");
}

/// 多条件过滤触发标量路径（Int64 + String）。
#[test]
fn scan_filtered_scalar_multi_condition() {
    let mut table = PaxTable::new(&make_entity());
    fill_blocks(&mut table, 1);

    let mut filters = HashMap::new();
    filters.insert("age".into(), json!(21));
    filters.insert("status".into(), json!("active"));
    let rows = table.scan_filtered(&filters);
    assert!(
        !rows.is_empty(),
        "age=21 AND status=active 应有匹配（标量多条件）"
    );
}

// ═══════════════════════════════════════════════════════════════
// 块 + 缓冲区混合过滤
// ═══════════════════════════════════════════════════════════════

/// 块数据 + 缓冲区数据混合过滤。
#[test]
fn scan_filtered_blocks_plus_buffer() {
    let mut table = PaxTable::new(&make_entity());
    fill_blocks(&mut table, 1);
    // 追加缓冲区行
    table.insert_row(1024, make_user(1024));
    table.insert_row(1025, make_user(1025));

    let mut filters = HashMap::new();
    filters.insert("status".into(), json!("active"));
    let rows = table.scan_filtered(&filters);
    assert_eq!(rows.len(), 1026, "块 1024 + 缓冲区 2 = 1026");
}

/// 块数据 + 缓冲区中不同 status 的行。
#[test]
fn scan_filtered_buffer_different_status() {
    let mut table = PaxTable::new(&make_entity());
    fill_blocks(&mut table, 1);
    // 缓冲区中写入 inactive 行
    let mut inactive = make_user(1024);
    inactive.insert("status".into(), json!("inactive"));
    table.insert_row(1024, inactive);

    let mut filters = HashMap::new();
    filters.insert("status".into(), json!("inactive"));
    let rows = table.scan_filtered(&filters);
    assert_eq!(rows.len(), 1, "仅缓冲区中 1 行 inactive");
}

// ═══════════════════════════════════════════════════════════════
// Aeris 候选块 + 不存在字段
// ═══════════════════════════════════════════════════════════════

/// 不存在的字段过滤 — precompute_filter_cols 返回空，全块扫描。
#[test]
fn scan_filtered_nonexistent_field_blocks() {
    let mut table = PaxTable::new(&make_entity());
    fill_blocks(&mut table, 1);

    let mut filters = HashMap::new();
    filters.insert("nonexistent".into(), json!("value"));
    let rows = table.scan_filtered(&filters);
    // 不存在字段 → filter_cols 为空 → 标量路径无过滤条件 → 全部行匹配
    assert_eq!(rows.len(), 1024, "不存在字段不应过滤任何行");
}

/// 多块过滤（2 块 = 2048 行）。
#[test]
fn scan_filtered_multi_blocks() {
    let mut table = PaxTable::new(&make_entity());
    fill_blocks(&mut table, 2);

    let mut filters = HashMap::new();
    filters.insert("status".into(), json!("active"));
    let rows = table.scan_filtered(&filters);
    assert_eq!(rows.len(), 2048, "2 块全部 status=active");
}

/// 多块 + SIMD 过滤。
#[test]
fn scan_filtered_multi_blocks_simd() {
    let mut table = PaxTable::new(&make_entity());
    fill_blocks(&mut table, 2);

    let mut filters = HashMap::new();
    filters.insert("age".into(), json!(21));
    let rows = table.scan_filtered(&filters);
    assert!(!rows.is_empty(), "多块 SIMD age=21 应有匹配");
}

// ═══════════════════════════════════════════════════════════════
// 空表/空过滤边界
// ═══════════════════════════════════════════════════════════════

/// 空表 + 空过滤 → 空结果。
#[test]
fn scan_filtered_empty_table_no_filter() {
    let table = PaxTable::new(&make_entity());
    let rows = table.scan_filtered(&HashMap::new());
    assert!(rows.is_empty(), "空表空过滤应返回空");
}

/// 仅缓冲区 + 空过滤 → 返回全部缓冲区行。
#[test]
fn scan_filtered_buffer_only_empty_filter() {
    let mut table = PaxTable::new(&make_entity());
    table.insert_row(1, make_user(1));
    table.insert_row(2, make_user(2));

    let rows = table.scan_filtered(&HashMap::new());
    assert_eq!(rows.len(), 2, "空过滤应返回全部缓冲区行");
}

/// 块数据 + 空过滤 → 返回全部块行。
#[test]
fn scan_filtered_blocks_empty_filter() {
    let mut table = PaxTable::new(&make_entity());
    fill_blocks(&mut table, 1);

    let rows = table.scan_filtered(&HashMap::new());
    assert_eq!(rows.len(), 1024, "空过滤应返回全部块行");
}

/// 按 name 精确匹配（标量路径）。
#[test]
fn scan_filtered_by_name_in_blocks() {
    let mut table = PaxTable::new(&make_entity());
    fill_blocks(&mut table, 1);

    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("user_500"));
    let rows = table.scan_filtered(&filters);
    assert_eq!(rows.len(), 1, "name=user_500 应匹配 1 行");
    assert_eq!(rows[0].key, 500);
}
