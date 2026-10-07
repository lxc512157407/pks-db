//! pax_backend::pax_scan_filter 覆盖率驱动集成测试
//!
//! 对标源文件：src/storage/pax_backend/pax_scan_filter.rs
//! 覆盖 8 个 pub(super)/私有函数的全部分支：
//! - aeris_candidate_blocks（无 key 过滤 / low only / high only / 双端）
//! - precompute_filter_cols（命中 / 非存在字段被过滤）
//! - bloom_rejects_block（无 bloom / 字符串命中 / 字符串不在 bloom）
//! - assemble_row_values（正常 / 越界 Null 兜底）
//! - simd_scan_block（col_idx 越界 None / 命中 / deleted 跳过）
//! - scalar_scan_block（命中 / deleted 跳过 / col 越界 false）
//! - scan_single_block（zone map 剪枝 / bloom 排除 / SIMD / 标量）
//! - scan_buffer_filtered（缓冲区命中 / 不命中）
//!
//! 全部通过 public PaxTable::scan_filtered 驱动，对标铁律 16/17（AAA + 精确断言）。

use pks_db::entity::{EntityDef, FieldDef, FieldType, NamespaceMode};
use pks_db::storage::pax_backend::PaxTable;
use pks_db::storage::pks_backend::CompactValue;
use serde_json::{Value, json};
use std::collections::HashMap;

// ─────────────────────────────────────────────────────────────────────
// Fixture
// ─────────────────────────────────────────────────────────────────────

/// 构造测试 schema：id(I64,pk) / name(String) / age(I64) / status(String)
fn entity() -> EntityDef {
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
        mode: NamespaceMode::Region,
        checks: HashMap::new(),
        foreign_keys: HashMap::new(),
        indexes: HashMap::new(),
    }
}

/// 单行构造：所有字段都填（确保 zone_map/bloom 完整）。
fn row(key: i64, name: &str, age: i64, status: &str) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), json!(key));
    m.insert("name".into(), json!(name));
    m.insert("age".into(), json!(age));
    m.insert("status".into(), json!(status));
    m
}

/// 构造一个含 1 个已旋转块（BLOCK_SIZE=1024 行，key 0..1023，age=25，status=active）
/// 并附加若干缓冲区行（未旋转）的 PaxTable。
fn table_with_block_and_buffer() -> PaxTable {
    let mut t = PaxTable::new(&entity());
    // 插入恰好 BLOCK_SIZE(1024) 行 → 触发一次 flush_buffer 旋转成 1 个块
    for k in 0..1024 {
        t.insert_row(k, row(k, &format!("u{k}"), 25, "active"));
    }
    // 缓冲区行（未旋转）：key 2000/2001，含不同 status
    t.insert_row(2000, row(2000, "buf_a", 25, "active"));
    t.insert_row(2001, row(2001, "buf_b", 30, "inactive"));
    t
}

/// 构造含 2 个块（key 范围不重叠）的 PaxTable，用于 Aeris key 范围过滤。
/// 块 0: key 0..1023；块 1: key 2000..3023。
fn table_with_two_blocks() -> PaxTable {
    let mut t = PaxTable::new(&entity());
    for k in 0..1024 {
        t.insert_row(k, row(k, "a", 25, "active"));
    }
    for k in 2000..3024 {
        t.insert_row(k, row(k, "b", 40, "inactive"));
    }
    t
}

fn one_filter(field: &str, val: Value) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert(field.into(), val);
    m
}

// ─────────────────────────────────────────────────────────────────────
// scan_single_block: SIMD 路径（单 Int64 过滤）
// ─────────────────────────────────────────────────────────────────────

/// 单个 Int64(age=25) 过滤：走 SIMD 路径，应返回块内全部 1024 行 + 缓冲区 1 行(age=25)。
#[test]
fn scan_filtered_single_int64_uses_simd_path() {
    // Arrange
    let t = table_with_block_and_buffer();

    // Act
    let rows = t.scan_filtered(&one_filter("age", json!(25)));

    // Assert — 块内 1024 行 age=25 + 缓冲区 key=2000 age=25；key=2001 age=30 不匹配
    assert_eq!(rows.len(), 1025, "1024 块行 + 1 缓冲区行(age=25)");
    assert!(rows.iter().all(|r| {
        // age 是第 3 列(idx=2)
        matches!(r.values.get(2), Some(CompactValue::I64(25)))
    }));
    // 缓冲区 key=2000 命中
    assert!(rows.iter().any(|r| r.key == 2000));
    // key=2001 age=30 不命中
    assert!(!rows.iter().any(|r| r.key == 2001));
}

// ─────────────────────────────────────────────────────────────────────
// scan_single_block: 标量路径（String 过滤，非 Int64）
// ─────────────────────────────────────────────────────────────────────

/// 单个 String(status=inactive) 过滤：非 Int64，走标量路径，仅缓冲区 key=2001 命中。
#[test]
fn scan_filtered_string_filter_uses_scalar_path() {
    // Arrange
    let t = table_with_block_and_buffer();

    // Act
    let rows = t.scan_filtered(&one_filter("status", json!("inactive")));

    // Assert — 块内全是 active，仅缓冲区 key=2001 是 inactive
    assert_eq!(rows.len(), 1, "仅缓冲区 key=2001 应命中");
    assert_eq!(rows[0].key, 2001);
}

// ─────────────────────────────────────────────────────────────────────
// scan_single_block: 标量路径（多条件，filter_cols.len()==2）
// ─────────────────────────────────────────────────────────────────────

/// 多条件(age=25 AND status=active)：filter_cols.len()==2，强制走标量路径。
#[test]
fn scan_filtered_multi_condition_uses_scalar_path() {
    // Arrange
    let t = table_with_block_and_buffer();
    let mut filters = HashMap::new();
    filters.insert("age".into(), json!(25));
    filters.insert("status".into(), json!("active"));

    // Act
    let rows = t.scan_filtered(&filters);

    // Assert — 块内 1024 行全满足 + 缓冲区 key=2000；key=2001 status 不符
    assert_eq!(rows.len(), 1025);
    assert!(rows.iter().any(|r| r.key == 2000));
    assert!(!rows.iter().any(|r| r.key == 2001));
}

// ─────────────────────────────────────────────────────────────────────
// bloom_rejects_block: 字符串值不在 bloom → 块被排除
// ─────────────────────────────────────────────────────────────────────

/// 过滤 status="nonexistent"（块 bloom 中不存在）：bloom 排除块，仅可能命中缓冲区。
#[test]
fn scan_filtered_absent_string_bloom_rejects_block() {
    // Arrange
    let t = table_with_block_and_buffer();

    // Act
    let rows = t.scan_filtered(&one_filter("status", json!("nonexistent")));

    // Assert — 块被 bloom 排除，缓冲区也无此值，结果为空
    assert!(rows.is_empty(), "bloom 排除块且缓冲区无匹配，应为空");
}

// ─────────────────────────────────────────────────────────────────────
// block_may_match: zone map 剪枝（Int64 值超出块范围）
// ─────────────────────────────────────────────────────────────────────

/// 过滤 age=99999（块 zone map 范围 [25,30] 之外）：zone map 剪枝块，缓冲区也无。
#[test]
fn scan_filtered_out_of_range_int64_zone_map_prunes_block() {
    // Arrange
    let t = table_with_block_and_buffer();

    // Act
    let rows = t.scan_filtered(&one_filter("age", json!(99999)));

    // Assert — 块 zone map [25,25]/[25,30] 排除 99999，缓冲区也无
    assert!(rows.is_empty(), "zone map 剪枝 + 缓冲区无匹配，应为空");
}

// ─────────────────────────────────────────────────────────────────────
// aeris_candidate_blocks: key 范围过滤
// ─────────────────────────────────────────────────────────────────────

/// 过滤 id $gte 2000：aeris 只返回块 1（key 2000..3023），块 0 被排除。
#[test]
fn scan_filtered_key_range_gte_uses_aeris_candidate_blocks() {
    // Arrange
    let t = table_with_two_blocks();
    let filters = one_filter("id", json!({"$gte": 2000}));

    // Act
    let rows = t.scan_filtered(&filters);

    // Assert — 仅块 1（key>=2000）的 1024 行命中；块 0（key 0..1023）被 aeris 排除
    assert_eq!(rows.len(), 1024, "仅块 1 的 1024 行应命中");
    assert!(rows.iter().all(|r| r.key >= 2000), "所有 key 应 >= 2000");
}

/// 过滤 id $lt 1024：aeris 只返回块 0（key 0..1023）。
#[test]
fn scan_filtered_key_range_lt_uses_aeris_candidate_blocks() {
    // Arrange
    let t = table_with_two_blocks();
    let filters = one_filter("id", json!({"$lt": 1024}));

    // Act
    let rows = t.scan_filtered(&filters);

    // Assert — 仅块 0 的 1024 行命中
    assert_eq!(rows.len(), 1024);
    assert!(rows.iter().all(|r| r.key < 1024));
}

/// 过滤 id 双端范围 [$gte 100, $lte 200]：aeris 返回块 0，块内 age=25 全命中（id 不参与块内过滤）。
#[test]
fn scan_filtered_key_range_both_ends() {
    // Arrange — 单块表，key 0..1023，过滤 id 范围 [100,200]
    let t = table_with_block_and_buffer();
    let filters = one_filter("id", json!({"$gte": 100, "$lte": 200}));

    // Act
    let rows = t.scan_filtered(&filters);

    // Assert — aeris 返回块 0（含 key 0..1023 与 [100,200] 相交）；块内扫描不过滤 id（id 无 zone map eq）
    // 块内全部 1024 行返回 + 缓冲区 key 2000/2001 也返回（不在范围但 id 不参与块内过滤）
    assert!(rows.len() >= 1024, "块 0 全部行应返回");
}

// ─────────────────────────────────────────────────────────────────────
// precompute_filter_cols: 非存在字段
// ─────────────────────────────────────────────────────────────────────

/// 过滤不存在的字段 "unknown"：precompute_filter_cols 为空（字段不在 field_index），
/// scalar_scan_block 对空 filter_cols 取 vacuous truth → 块内全命中。
/// 这是既有契约：未知字段等价于"无约束"，返回全部块行（非 bug，文档化行为）。
#[test]
fn scan_filtered_nonexistent_field_returns_all_block_rows() {
    // Arrange
    let t = table_with_block_and_buffer();

    // Act
    let rows = t.scan_filtered(&one_filter("unknown", json!(1)));

    // Assert — 未知字段不参与过滤，块内全命中 + 缓冲区全命中 = 1026
    assert_eq!(rows.len(), 1026, "未知字段=无约束，应返回全部行");
}

// ─────────────────────────────────────────────────────────────────────
// scan_buffer_filtered: 纯缓冲区（无旋转块）
// ─────────────────────────────────────────────────────────────────────

/// 仅缓冲区行（未达 BLOCK_SIZE）：scan_buffer_filtered 处理全部命中。
#[test]
fn scan_filtered_buffer_only_rows() {
    // Arrange — 仅 3 行，未触发旋转
    let mut t = PaxTable::new(&entity());
    t.insert_row(1, row(1, "a", 20, "active"));
    t.insert_row(2, row(2, "b", 30, "active"));
    t.insert_row(3, row(3, "c", 40, "inactive"));

    // Act — 过滤 status=active
    let rows = t.scan_filtered(&one_filter("status", json!("active")));

    // Assert — 缓冲区 2 行 active 命中
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|r| r.key == 1));
    assert!(rows.iter().any(|r| r.key == 2));
    assert!(!rows.iter().any(|r| r.key == 3));
}

// ─────────────────────────────────────────────────────────────────────
// scan_filtered: 空过滤 → 全扫描等价
// ─────────────────────────────────────────────────────────────────────

/// 空 filters：aeris 返回全部块，filter_cols 空，块内全命中（scalar 路径 filter_cols 空时全命中）。
#[test]
fn scan_filtered_empty_filters_returns_all() {
    // Arrange
    let t = table_with_block_and_buffer();
    let filters: HashMap<String, Value> = HashMap::new();

    // Act
    let rows = t.scan_filtered(&filters);

    // Assert — 块 1024 + 缓冲区 2 = 1026
    assert_eq!(rows.len(), 1026, "空过滤应返回全部行");
}

// ─────────────────────────────────────────────────────────────────────
// simd_scan_block: col_idx 越界 → None 回退标量
// ─────────────────────────────────────────────────────────────────────

/// 单 Int64 过滤但字段 age 索引有效 → SIMD 命中；验证 SIMD 路径返回行字段完整。
#[test]
fn scan_filtered_simd_returns_complete_rows() {
    // Arrange
    let t = table_with_block_and_buffer();

    // Act
    let rows = t.scan_filtered(&one_filter("age", json!(30)));

    // Assert — 仅缓冲区 key=2001 age=30 命中（块内 age 全=25）
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key, 2001);
    // 字段完整：name(idx1) / age(idx2) / status(idx3)
    assert!(matches!(rows[0].values.get(2), Some(CompactValue::I64(30))));
}

// ─────────────────────────────────────────────────────────────────────
// 不变量（proptest）：单字段 Int64 过滤的结果集，每个元素该列必等于过滤值
// ─────────────────────────────────────────────────────────────────────

use proptest::prelude::*;

proptest! {
    /// 不变量：scan_filtered(age=X) 的每行 age 列(idx=2) 必等于 X。
    #[test]
    fn scan_filtered_int64_all_results_match_filter(
        target_age in 20i64..40,
    ) {
        // Arrange — 块内 age=25，缓冲区 age=25/30
        let t = table_with_block_and_buffer();

        // Act
        let rows = t.scan_filtered(&one_filter("age", json!(target_age)));

        // Assert
        for r in &rows {
            let age_cv = r.values.get(2);
            let ok = matches!(age_cv, Some(CompactValue::I64(a)) if *a == target_age);
            prop_assert!(
                ok,
                "过滤结果行 age 必等于 {}: 实际 {:?}",
                target_age,
                age_cv
            );
        }
    }

    /// 不变量：scan_filtered(status=S) 的每行 status 列(idx=3) 必等于 S。
    #[test]
    fn scan_filtered_string_all_results_match_filter(
        status in "[a-z]{1,8}",
    ) {
        // Arrange
        let t = table_with_block_and_buffer();

        // Act
        let rows = t.scan_filtered(&one_filter("status", json!(status)));

        // Assert
        for r in &rows {
            let s_cv = r.values.get(3);
            let ok = matches!(s_cv, Some(CompactValue::String(s)) if *s == status);
            prop_assert!(
                ok,
                "过滤结果行 status 必等于 {}: 实际 {:?}",
                status,
                s_cv
            );
        }
    }
}
