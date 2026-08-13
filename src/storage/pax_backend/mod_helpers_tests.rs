//! pax_backend::mod_helpers GPU 行组装辅助单元测试（铁律 16：pub(crate)/私有 src/ 内嵌）。
//!
//! 覆盖 locate_row / assemble_row / build_rows_from_gpu_indices / collect_column_f64。
//! 这些函数为 GPU 扫描准备数据，本身纯内存操作（不依赖 GPU），却 0% 覆盖——真缺口。
//! 经 super::PaxBackend 访问 pub(crate)/私有关联函数，零可见性改动。

use super::PaxBackend;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::storage::pax_backend::{PaxBlock, PaxTable};
use serde_json::{Value, json};
use std::collections::HashMap;

/// 构造含单 block（指定行）的 PaxTable。
fn table_with_rows(fields: &[&str], rows: &[(i64, Vec<Value>)]) -> PaxTable {
    let entity = EntityDef {
        table_name: "t".to_string(),
        fields: fields
            .iter()
            .map(|name| FieldDef {
                name: name.to_string(),
                field_type: FieldType::I64,
                primary_key: false,
                nullable: true,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let mut table = PaxTable::new(&entity);
    let field_names: Vec<String> = fields.iter().map(|s| s.to_string()).collect();
    let hm_rows: Vec<(i64, HashMap<String, Value>)> = rows
        .iter()
        .map(|(k, vals)| {
            let mut m = HashMap::new();
            for (i, f) in fields.iter().enumerate() {
                m.insert(f.to_string(), vals[i].clone());
            }
            (*k, m)
        })
        .collect();
    table
        .blocks
        .push(PaxBlock::rotate_from_rows(&hm_rows, &field_names));
    table
}

// ===== locate_row =====

/// 全局行索引 0 → (block 0, offset 0)。
#[test]
fn locate_row_first_index_returns_first_block_offset_zero() {
    let table = table_with_rows(&["x"], &[(1, vec![json!(10)]), (2, vec![json!(20)])]);

    assert_eq!(PaxBackend::locate_row(&table, 0), Some((0, 0)));
    assert_eq!(PaxBackend::locate_row(&table, 1), Some((0, 1)));
}

/// 越界索引返回 None。
#[test]
fn locate_row_out_of_range_returns_none() {
    let table = table_with_rows(&["x"], &[(1, vec![json!(10)])]);

    assert_eq!(
        PaxBackend::locate_row(&table, 1),
        None,
        "仅 1 行，索引 1 越界"
    );
    assert_eq!(PaxBackend::locate_row(&table, 100), None);
}

/// 多 block 时跨块定位。
#[test]
fn locate_row_spans_multiple_blocks() {
    let mut table = table_with_rows(&["x"], &[(1, vec![json!(10)]), (2, vec![json!(20)])]);
    // 再 push 一个 1 行的 block
    let rows2: Vec<(i64, HashMap<String, Value>)> =
        vec![(3, HashMap::from([("x".to_string(), json!(30))]))];
    table
        .blocks
        .push(PaxBlock::rotate_from_rows(&rows2, &["x".to_string()]));

    // block 0 有 2 行，block 1 有 1 行
    assert_eq!(
        PaxBackend::locate_row(&table, 2),
        Some((1, 0)),
        "索引 2 应在 block 1 offset 0"
    );
}

// ===== assemble_row =====

/// 从 block 组装正确的字段。
#[test]
fn assemble_row_builds_fields_from_block() {
    let table = table_with_rows(&["a", "b"], &[(5, vec![json!(10), json!(20)])]);
    let block = &table.blocks[0];

    let row = PaxBackend::assemble_row(block, 0, &table.field_names, 2);

    assert_eq!(row.key, 5);
    let map = row.into_hashmap();
    assert_eq!(map.get("a"), Some(&json!(10)));
    assert_eq!(map.get("b"), Some(&json!(20)));
}

/// num_fields 超过实际列数时，多余字段填 Null。
#[test]
fn assemble_row_missing_column_fills_null() {
    // block 只有 1 列，但按 2 字段组装
    let table = table_with_rows(&["a"], &[(1, vec![json!(10)])]);
    let block = &table.blocks[0];
    let field_names: Vec<String> = vec!["a".to_string(), "b".to_string()];

    let row = PaxBackend::assemble_row(block, 0, &field_names, 2);

    let map = row.into_hashmap();
    assert_eq!(map.get("a"), Some(&json!(10)));
    assert_eq!(map.get("b"), Some(&Value::Null), "缺失列 b 应填 Null");
}

// ===== build_rows_from_gpu_indices =====

/// 返回索引对应的行。
#[test]
fn build_rows_returns_matching_rows() {
    let table = table_with_rows(&["x"], &[(1, vec![json!(10)]), (2, vec![json!(20)])]);

    let rows = PaxBackend::build_rows_from_gpu_indices(&table, &[0, 1]);

    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].key, 1);
    assert_eq!(rows[1].key, 2);
}

/// 越界行索引被跳过。
#[test]
fn build_rows_skips_out_of_range_indices() {
    let table = table_with_rows(&["x"], &[(1, vec![json!(10)])]);

    let rows = PaxBackend::build_rows_from_gpu_indices(&table, &[0, 99]);

    assert_eq!(rows.len(), 1, "索引 99 越界应跳过，仅返回 1 行");
    assert_eq!(rows[0].key, 1);
}

/// 已删除行被跳过。
#[test]
fn build_rows_skips_deleted_rows() {
    let mut table = table_with_rows(&["x"], &[(1, vec![json!(10)]), (2, vec![json!(20)])]);
    table.blocks[0].deleted[0] = true; // 标记 row 0 已删除

    let rows = PaxBackend::build_rows_from_gpu_indices(&table, &[0, 1]);

    assert_eq!(rows.len(), 1, "已删除的 row 0 应跳过");
    assert_eq!(rows[0].key, 2);
}

// ===== collect_column_f64 =====

/// 收集指定列所有 f64 值。
#[test]
fn collect_column_f64_gathers_all_values() {
    let table = table_with_rows(&["x"], &[(1, vec![json!(10)]), (2, vec![json!(20)])]);

    let values = PaxBackend::collect_column_f64(&table, 0, 4);

    assert_eq!(values.len(), 2);
    assert!(values.contains(&10.0));
    assert!(values.contains(&20.0));
}

// ===== Cold Recovery 闭环（P0 修复验证）=====
//
// 验证 Warm→Cold 淘汰后，ensure_block_hot 能用真实 handle 经 read_block 恢复块。
// 修复前：handle 被 maybe_rebalance 丢弃 + cold recovery 只认 lsn_for →
//         LocalFile/ObjectStore 后端块"写出去读不回来"。

use crate::storage::tiered_store::{
    TieredConfig, TieredStore, backends::LocalFileBlockPersistence,
};

/// 构造带 LocalFile 冷层后端 + 极小 warm budget 的 PaxTable，用于触发 evict。
fn table_with_local_cold() -> (PaxTable, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let persistence = std::sync::Arc::new(LocalFileBlockPersistence::new(tmp.path()).unwrap());
    let entity = EntityDef {
        table_name: "cold_test".to_string(),
        fields: vec![FieldDef {
            name: "v".to_string(),
            field_type: FieldType::I64,
            primary_key: false,
            nullable: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut table = PaxTable::new(&entity);
    // 极小 warm_budget（1 字节）→ 任何块 demote 后立刻超预算触发 evict。
    table.tiered = TieredStore::new(TieredConfig {
        hot_budget: 64 * 1024 * 1024,
        warm_budget: 1,
        compress_config: Default::default(),
        ..TieredConfig::default()
    });
    table.persistence = Some(persistence);
    (table, tmp)
}

/// P0 回归：LocalFile cold recovery 闭环——demote → evict(写冷层) →
/// ensure_block_hot(读冷层恢复) → 数据完整。
#[test]
fn cold_recovery_localfile_roundtrip() {
    let (mut table, _tmp) = table_with_local_cold();

    // 构造一个 block（2 行）并注册进 Hot 层。
    let rows: Vec<(i64, HashMap<String, Value>)> = vec![
        (
            100,
            [(String::from("v"), json!(1000))].into_iter().collect(),
        ),
        (
            200,
            [(String::from("v"), json!(2000))].into_iter().collect(),
        ),
    ];
    let mut block = PaxBlock::rotate_from_rows(&rows, &["v".to_string()]);
    block.estimated_size = 512;
    table.blocks.push(block);
    table.tiered.register_hot(0, 512);

    // Hot → Warm：直接调 demote_block（绕过 needs_demotion 的 hot_over_budget 检查，
    // 测试聚焦 cold recovery 而非 demotion 触发条件）。
    let keys = std::mem::take(&mut table.blocks[0].keys);
    let deleted = std::mem::take(&mut table.blocks[0].deleted);
    let row_count = table.blocks[0].row_count;
    let columns = std::mem::take(&mut table.blocks[0].columns);
    table
        .tiered
        .demote_block(0, keys, deleted, row_count, &columns);
    table.blocks[0].evicted = true;
    table.blocks[0].columns = columns;
    table.blocks[0].columns.clear();
    assert!(table.blocks[0].evicted, "block 应已降级到 Warm（evicted）");

    // Warm → Cold：maybe_rebalance 的 evict_over_budget（warm_budget=1 极小，必触发）
    // 内部 write_block 返回 handle，经 record_cold_handle 存入 cold_blocks。
    table.maybe_rebalance();
    assert!(
        table.tiered.is_cold(0),
        "block 应已淘汰到 Cold 层（cold_blocks 含 0）"
    );
    // 验证 handle 被记录（非空）—— 这是 P0 修复的核心。
    let (handle, _ts) = table.tiered.get_cold_handle(0).expect("cold handle 应存在");
    assert!(
        !handle.is_empty(),
        "handle 不应为空（P0：真实 handle 已记录）"
    );

    // 确认 Warm 层已无 block 0（evict 已移除）
    assert!(
        table.tiered.promote_block(0).is_none(),
        "Warm 层不应有 block 0（已 evict）"
    );

    // Cold recovery：ensure_block_hot 应从 LocalFile 读回块并 promote
    table.ensure_block_hot(0);
    assert!(
        !table.blocks[0].evicted,
        "ensure_block_hot 后 block 应已恢复到 Hot（evicted=false）"
    );
    // 数据完整
    assert_eq!(table.blocks[0].keys, vec![100, 200]);
    assert_eq!(table.blocks[0].row_count, 2);
}

/// P0 边界：cold recovery 后块从 cold_blocks 移除（delete_block 清理）。
#[test]
fn cold_recovery_removes_from_cold_index() {
    let (mut table, _tmp) = table_with_local_cold();
    let rows: Vec<(i64, HashMap<String, Value>)> =
        vec![(1, [(String::from("v"), json!(10))].into_iter().collect())];
    let mut block = PaxBlock::rotate_from_rows(&rows, &["v".to_string()]);
    block.estimated_size = 256;
    table.blocks.push(block);
    table.tiered.register_hot(0, 256);

    // Hot → Warm → Cold
    let keys = std::mem::take(&mut table.blocks[0].keys);
    let deleted = std::mem::take(&mut table.blocks[0].deleted);
    let row_count = table.blocks[0].row_count;
    let columns = std::mem::take(&mut table.blocks[0].columns);
    table
        .tiered
        .demote_block(0, keys, deleted, row_count, &columns);
    table.blocks[0].evicted = true;
    table.blocks[0].columns = columns;
    table.blocks[0].columns.clear();
    table.maybe_rebalance();
    assert!(table.tiered.is_cold(0));

    // 恢复
    table.ensure_block_hot(0);
    assert!(!table.tiered.is_cold(0), "恢复后应从 cold_blocks 移除");
    assert!(!table.blocks[0].evicted);
}

// ===== ObjectStore cold recovery 闭环（feature object-store）=====
//
// 验证对象存储后端（S3/OSS/MinIO 协议）经 PaxTable 层 evict→promote 往返。
// 用 object_store::memory::InMemory（零外部依赖），证明除真实网络外的完整闭环。
// 修复前：该路径与 LocalFile 同样"写出去读不回来"（handle 丢弃 + 只认 lsn_for）。

#[cfg(feature = "object-store")]
fn table_with_object_store_cold() -> PaxTable {
    use crate::storage::tiered_store::backends::ObjectStoreBlockPersistence;
    let persistence: std::sync::Arc<
        dyn crate::storage::tiered_store::BlockPersistence + Send + Sync,
    > = ObjectStoreBlockPersistence::in_memory("pks/cold").into_arc();
    let entity = EntityDef {
        table_name: "os_cold_test".to_string(),
        fields: vec![FieldDef {
            name: "v".to_string(),
            field_type: FieldType::I64,
            primary_key: false,
            nullable: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut table = PaxTable::new(&entity);
    table.tiered = TieredStore::new(TieredConfig {
        hot_budget: 64 * 1024 * 1024,
        warm_budget: 1,
        compress_config: Default::default(),
        ..TieredConfig::default()
    });
    table.persistence = Some(persistence);
    table
}

/// P0 回归（对象存储）：evict→promote 经 InMemory 对象存储往返，数据完整。
#[cfg(feature = "object-store")]
#[test]
fn cold_recovery_object_store_roundtrip() {
    let mut table = table_with_object_store_cold();

    let rows: Vec<(i64, HashMap<String, Value>)> = vec![
        (10, [(String::from("v"), json!(111))].into_iter().collect()),
        (20, [(String::from("v"), json!(222))].into_iter().collect()),
        (30, [(String::from("v"), json!(333))].into_iter().collect()),
    ];
    let mut block = PaxBlock::rotate_from_rows(&rows, &["v".to_string()]);
    block.estimated_size = 512;
    table.blocks.push(block);
    table.tiered.register_hot(0, 512);

    // Hot → Warm（直接 demote，绕过 hot_over_budget 检查）
    let keys = std::mem::take(&mut table.blocks[0].keys);
    let deleted = std::mem::take(&mut table.blocks[0].deleted);
    let row_count = table.blocks[0].row_count;
    let columns = std::mem::take(&mut table.blocks[0].columns);
    table
        .tiered
        .demote_block(0, keys, deleted, row_count, &columns);
    table.blocks[0].evicted = true;
    table.blocks[0].columns = columns;
    table.blocks[0].columns.clear();

    // Warm → Cold（maybe_rebalance 内部 evict_over_budget + write_block 存 handle）
    table.maybe_rebalance();
    assert!(table.tiered.is_cold(0), "块应淘汰到对象存储冷层");
    let (handle, _ts) = table.tiered.get_cold_handle(0).expect("cold handle 应存在");
    assert!(!handle.is_empty(), "P0：真实 handle 应被记录");
    // object key 布局 = prefix/table/idx.blk
    assert_eq!(
        std::str::from_utf8(&handle).unwrap(),
        "pks/cold/os_cold_test/0.blk"
    );

    // Cold recovery：从对象存储读回
    table.ensure_block_hot(0);
    assert!(!table.blocks[0].evicted, "应从对象存储恢复到 Hot");
    assert_eq!(table.blocks[0].keys, vec![10, 20, 30]);
    assert_eq!(table.blocks[0].row_count, 3);
}
