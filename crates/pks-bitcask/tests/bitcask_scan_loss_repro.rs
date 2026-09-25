//! F-1 纯 bitcask 级复现器（2026-09-25 立即修复轮）。
//!
//! 双路径定位：`scan_raw_direct`（direct_index 快路径）与 `for_each_value`
//! 慢路径分别测——Pax 级复现（EntityDef 无 i64 主键标记 → direct 未启用 →
//! 走慢路径）已丢行，本复现器在引擎层独立确认哪条路径受染。
//!
//! 运行：cargo test -p pks-bitcask --test bitcask_scan_loss_repro -- --ignored --nocapture
#![cfg(test)]

use pks_bitcask::bitcask_backend::BitcaskBackend;
use pks_common::entity::entity_def::EntityDef;
use pks_common::entity::field::{FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;

fn entity_of(table: &str, with_pk: bool) -> EntityDef {
    EntityDef {
        table_name: table.into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: with_pk,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 慢路径复现（无 pk → 无 direct_index → for_each_value）——Pax 复现同构。
/// 判决实验：写入后 sleep 90s 再扫（对齐 Pax 复现的 86s 时长——隔离"时间维
/// 后台动作"（region seal / vlog 滚动 / GC 线程）是否是丢行触发器）。
#[test]
#[ignore = "F-1 复现器：修复前 expected fail"]
fn slow_path_for_each_value_loses_rows() {
    let dir = tempfile::tempdir().expect("tmpdir");
    let be = BitcaskBackend::open_path(dir.path()).expect("open");
    let table = "repro_slow";
    StorageBackend::create_table(&be, &entity_of(table, false)).expect("create");

    let n: i64 = 30000;
    for k in 1..=n {
        let values = vec![CompactValue::I64(k), CompactValue::String("x".repeat(112))];
        be.insert_binary(table, k, &values).expect("insert");
    }

    // 时间维判决：对齐 Pax 复现时长
    std::thread::sleep(std::time::Duration::from_secs(90));

    let rows = StorageBackend::scan_raw(&be, table).expect("trait scan_raw");
    let mut keys: Vec<i64> = rows.iter().map(|(k, _)| *k).collect();
    keys.sort_unstable();
    keys.dedup();
    let missing: Vec<i64> = (1..=n).filter(|k| !keys.binary_search(k).is_ok()).collect();
    println!(
        "[SLOW for_each_value +90s] rows={} missing={} {:?}",
        rows.len(),
        missing.len(),
        &missing[..missing.len().min(10)]
    );
    // 点查对照（缺失行的可见性）
    if !missing.is_empty() {
        let probe: Vec<(i64, bool)> = missing
            .iter()
            .take(6)
            .map(|k| (*k, StorageBackend::get(&be, table, *k).unwrap().is_some()))
            .collect();
        println!("    点查对照：{:?}", probe);
    }
    assert!(
        missing.is_empty(),
        "F-1 引擎慢路径（+90s）复现：缺失 {:?}",
        &missing[..missing.len().min(10)]
    );
}

/// 快路径复现（i64 pk → direct_index 启用 → scan_raw_direct）
#[test]
#[ignore = "F-1 复现器：修复前 expected fail"]
fn fast_path_scan_direct_loses_rows() {
    let dir = tempfile::tempdir().expect("tmpdir");
    let be = BitcaskBackend::open_path(dir.path()).expect("open");
    let table = "repro_fast";
    StorageBackend::create_table(&be, &entity_of(table, true)).expect("create");

    let n: i64 = 30000;
    for k in 1..=n {
        let values = vec![CompactValue::I64(k), CompactValue::String("x".repeat(112))];
        be.insert_binary(table, k, &values).expect("insert");
    }

    // direct 快路径必须可用（direct_index 已启用）
    let fast = be
        .engine
        .scan_raw_direct(table)
        .expect("scan_raw_direct 应可用（i64 pk 表）");
    let mut keys: Vec<i64> = fast.iter().map(|(k, _)| *k).collect();
    keys.sort_unstable();
    keys.dedup();
    let missing: Vec<i64> = (1..=n).filter(|k| !keys.binary_search(k).is_ok()).collect();
    println!(
        "[FAST scan_raw_direct] rows={} missing={} {:?}",
        fast.len(),
        missing.len(),
        &missing[..missing.len().min(10)]
    );
    assert!(
        missing.is_empty(),
        "F-1 引擎快路径复现：缺失 {:?}",
        &missing[..missing.len().min(10)]
    );
}
