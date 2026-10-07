//! pax_table_scan.rs 覆盖率测试 — scan_all / scan_projected / scan_filtered
//!
//! 对标 src/storage/pax_backend/pax_table_scan.rs：
//! - scan_all：全扫描（自适应并行/串行 + 缓冲区合并）
//! - scan_projected：投影扫描（列裁剪 + 缓冲区投影）
//! - scan_filtered：过滤扫描（Aeris 候选块 + 块扫描 + 缓冲区扫描）
//!
//! 测试策略：
//! 1. 空表扫描（无块无缓冲区）
//! 2. 仅缓冲区（行未旋转为列存）
//! 3. 已旋转为列存块（insert_row 满 BLOCK_SIZE 后 flush）
//! 4. 块 + 缓冲区混合
//! 5. 投影：空字段集、单列、多列、不存在字段
//! 6. 过滤：空过滤、按值过滤

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::pax_backend::PaxTable;
use serde_json::{Value, json};
use std::collections::HashMap;

// ═══════════════════════════════════════════════════════════════
// 辅助函数
// ═══════════════════════════════════════════════════════════════

/// 构造测试 entity（users 表：id, name, age, status）
fn make_entity() -> EntityDef {
    EntityDef {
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
        checks: std::collections::HashMap::new(),
    foreign_keys: std::collections::HashMap::new(),
    indexes: std::collections::HashMap::new(),
}
}

/// 构造一行用户数据
fn make_user(key: i64) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), json!(key));
    m.insert("name".into(), json!(format!("user_{key}")));
    m.insert("age".into(), json!(20 + key % 50));
    m.insert("status".into(), json!("active"));
    m
}

// ═══════════════════════════════════════════════════════════════
// scan_all — 全扫描
// ═══════════════════════════════════════════════════════════════

/// 空表 scan_all 返回空 Vec。
#[test]
fn scan_all_empty_table() {
    let table = PaxTable::new(&make_entity());
    let rows = table.scan_all();
    assert!(rows.is_empty(), "空表 scan_all 应返回空 Vec");
}

/// 仅缓冲区（未旋转）scan_all 返回缓冲区中的行。
#[test]
fn scan_all_buffer_only() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    table.insert_row(1, make_user(1));
    table.insert_row(2, make_user(2));
    table.insert_row(3, make_user(3));

    let rows = table.scan_all();
    assert_eq!(rows.len(), 3, "缓冲区 3 行应全部返回");
    assert_eq!(rows[0].key, 1, "第 1 行 key=1");
    assert_eq!(rows[2].key, 3, "第 3 行 key=3");
}

/// 已旋转为列存块后 scan_all 返回块中的行。
#[test]
fn scan_all_with_blocks() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    // 插入 2000 行，触发多次旋转（BLOCK_SIZE=1024）
    for i in 0..2000i64 {
        table.insert_row(i, make_user(i));
    }

    let rows = table.scan_all();
    assert_eq!(rows.len(), 2000, "应返回全部 2000 行");
}

/// 块 + 缓冲区混合 scan_all 返回全部行。
#[test]
fn scan_all_blocks_and_buffer() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    // 插入 1024 行 → 旋转为 1 个块
    for i in 0..1024i64 {
        table.insert_row(i, make_user(i));
    }
    // 再插入 5 行到缓冲区
    for i in 1024..1029i64 {
        table.insert_row(i, make_user(i));
    }

    let rows = table.scan_all();
    assert_eq!(rows.len(), 1029, "应返回 1024（块）+ 5（缓冲区）= 1029 行");
}

/// scan_all 结果的 field_names 正确。
#[test]
fn scan_all_field_names_correct() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    table.insert_row(1, make_user(1));

    let rows = table.scan_all();
    assert_eq!(rows.len(), 1);
    let expected: Vec<String> = vec!["id", "name", "age", "status"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(
        rows[0].field_names.as_ref(),
        &expected,
        "field_names 应与 entity 定义一致"
    );
}

// ═══════════════════════════════════════════════════════════════
// scan_projected — 投影扫描
// ═══════════════════════════════════════════════════════════════

/// 空字段集 scan_projected 委托 scan_all。
#[test]
fn scan_projected_empty_fields_delegates_to_scan_all() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    table.insert_row(1, make_user(1));
    table.insert_row(2, make_user(2));

    let rows = table.scan_projected(&[]);
    assert_eq!(rows.len(), 2, "空投影应返回全部行");
}

/// 单列投影 — 仅返回指定列。
#[test]
fn scan_projected_single_field() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    table.insert_row(1, make_user(1));
    table.insert_row(2, make_user(2));

    let rows = table.scan_projected(&["name".into()]);
    assert_eq!(rows.len(), 2, "应返回 2 行");
    assert_eq!(
        rows[0].field_names.as_ref(),
        &vec!["name".to_string()],
        "投影后 field_names 应仅含 name"
    );
}

/// 多列投影 — 返回指定列子集。
#[test]
fn scan_projected_multi_fields() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    table.insert_row(1, make_user(1));

    let rows = table.scan_projected(&["name".into(), "age".into()]);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].field_names.as_ref(),
        &vec!["name".to_string(), "age".to_string()],
        "投影字段顺序一致"
    );
}

/// 不存在的字段投影 — 被过滤掉，结果行值可能为 Null。
#[test]
fn scan_projected_nonexistent_field() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    table.insert_row(1, make_user(1));

    let rows = table.scan_projected(&["nonexistent".into()]);
    // 不存在字段 → col_indices 为空，但仍遍历 fields 构造行
    assert_eq!(rows.len(), 1, "缓冲区行仍应返回");
}

/// 投影扫描含已旋转块 + 缓冲区。
#[test]
fn scan_projected_blocks_and_buffer() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    for i in 0..1024i64 {
        table.insert_row(i, make_user(i));
    }
    for i in 1024..1026i64 {
        table.insert_row(i, make_user(i));
    }

    let rows = table.scan_projected(&["age".into()]);
    assert_eq!(rows.len(), 1026, "应返回块 + 缓冲区全部行");
    assert_eq!(rows[0].field_names.as_ref(), &vec!["age".to_string()]);
}

/// 空表投影扫描返回空 Vec。
#[test]
fn scan_projected_empty_table() {
    let table = PaxTable::new(&make_entity());
    let rows = table.scan_projected(&["name".into(), "age".into()]);
    assert!(rows.is_empty(), "空表投影应返回空 Vec");
}

// ═══════════════════════════════════════════════════════════════
// scan_filtered — 过滤扫描
// ═══════════════════════════════════════════════════════════════

/// 空过滤 scan_filtered 返回全部行（缓冲区）。
#[test]
fn scan_filtered_empty_filters_buffer() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    table.insert_row(1, make_user(1));
    table.insert_row(2, make_user(2));

    let filters = HashMap::new();
    let rows = table.scan_filtered(&filters);
    assert_eq!(rows.len(), 2, "空过滤应返回全部缓冲区行");
}

/// 按 status 过滤 — 匹配所有行（全为 active）。
#[test]
fn scan_filtered_by_status_all_match() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    table.insert_row(1, make_user(1));
    table.insert_row(2, make_user(2));

    let mut filters = HashMap::new();
    filters.insert("status".into(), json!("active"));
    let rows = table.scan_filtered(&filters);
    assert_eq!(rows.len(), 2, "全部 status=active 应返回 2 行");
}

/// 按 status 过滤 — 无匹配。
#[test]
fn scan_filtered_by_status_no_match() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    table.insert_row(1, make_user(1));

    let mut filters = HashMap::new();
    filters.insert("status".into(), json!("inactive"));
    let rows = table.scan_filtered(&filters);
    assert_eq!(rows.len(), 0, "status=inactive 无匹配应返回 0 行");
}

/// 按 name 过滤 — 精确匹配单行。
#[test]
fn scan_filtered_by_name_single_match() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    table.insert_row(1, make_user(1));
    table.insert_row(2, make_user(2));

    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("user_1"));
    let rows = table.scan_filtered(&filters);
    assert_eq!(rows.len(), 1, "name=user_1 应精确匹配 1 行");
    assert_eq!(rows[0].key, 1);
}

/// 过滤扫描含已旋转块。
#[test]
fn scan_filtered_with_blocks() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    for i in 0..1024i64 {
        table.insert_row(i, make_user(i));
    }

    let mut filters = HashMap::new();
    filters.insert("status".into(), json!("active"));
    let rows = table.scan_filtered(&filters);
    assert_eq!(rows.len(), 1024, "块中 1024 行全部 status=active");
}

/// 过滤扫描含块 + 缓冲区。
#[test]
fn scan_filtered_blocks_and_buffer() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    for i in 0..1024i64 {
        table.insert_row(i, make_user(i));
    }
    for i in 1024..1026i64 {
        table.insert_row(i, make_user(i));
    }

    let mut filters = HashMap::new();
    filters.insert("status".into(), json!("active"));
    let rows = table.scan_filtered(&filters);
    assert_eq!(rows.len(), 1026, "块 1024 + 缓冲区 2 = 1026 行");
}

/// 空表过滤扫描返回空 Vec。
#[test]
fn scan_filtered_empty_table() {
    let table = PaxTable::new(&make_entity());
    let mut filters = HashMap::new();
    filters.insert("status".into(), json!("active"));
    let rows = table.scan_filtered(&filters);
    assert!(rows.is_empty(), "空表过滤应返回空 Vec");
}

/// 按 age 过滤（整数列）。
#[test]
fn scan_filtered_by_age() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    // user_1 age=21, user_2 age=22
    table.insert_row(1, make_user(1));
    table.insert_row(2, make_user(2));

    let mut filters = HashMap::new();
    filters.insert("age".into(), json!(21));
    let rows = table.scan_filtered(&filters);
    assert_eq!(rows.len(), 1, "age=21 应匹配 1 行");
    assert_eq!(rows[0].key, 1);
}

/// 多字段过滤 — AND 语义。
#[test]
fn scan_filtered_multi_fields_and() {
    let entity = make_entity();
    let mut table = PaxTable::new(&entity);
    table.insert_row(1, make_user(1));
    table.insert_row(2, make_user(2));

    let mut filters = HashMap::new();
    filters.insert("status".into(), json!("active"));
    filters.insert("name".into(), json!("user_1"));
    let rows = table.scan_filtered(&filters);
    assert_eq!(rows.len(), 1, "status=active AND name=user_1 应匹配 1 行");
}
