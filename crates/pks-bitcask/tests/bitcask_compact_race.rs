//! F-1 GC compact↔前台写竞态回归（BATCH-46，2026-09-25 修复锚点）。
//!
//! 缺陷：compact 的 recovery_scan→reset(swap)→re-insert 期间，并发 insert 的
//! 行落进被换掉的旧文件（索引在、数据亡 = 点查可见 scan 丢失）。
//! 修复：write_barrier——写路径读锁 / compact 写锁。
//! 本测试直接制造竞态窗口：主线程持续写，同时触发 compact，终局零丢失。
//!
//! 运行：cargo test -p pks-bitcask --test bitcask_compact_race -- --test-threads=1
#![cfg(test)]

use pks_bitcask::bitcask_backend::BitcaskBackend;
use pks_common::entity::entity_def::EntityDef;
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;

#[test]
fn compact_race_with_foreground_writes_zero_loss() {
    let dir = tempfile::tempdir().expect("tmpdir");
    let be = BitcaskBackend::open_path(dir.path()).expect("open");
    let table = "race_t";
    let entity = EntityDef {
        table_name: table.into(),
        ..Default::default()
    };
    StorageBackend::create_table(&be, &entity).expect("create");

    let total: i64 = 12000;
    // 前台写 + 并发 compact：scoped 线程共享 &be（BitcaskBackend 内部 Arc/Sync）
    std::thread::scope(|s| {
        s.spawn(|| {
            for k in 1..=total {
                let values = vec![CompactValue::I64(k), CompactValue::String("y".repeat(64))];
                be.insert_binary(table, k, &values).expect("insert");
            }
        });
        s.spawn(|| {
            for _ in 0..6 {
                std::thread::sleep(std::time::Duration::from_millis(80));
                let _ = be.engine.compact();
            }
        });
    });

    // 终局对账：scan 与点查双口径零丢失
    let rows = StorageBackend::scan_raw(&be, table).expect("scan");
    let mut keys: Vec<i64> = rows.iter().map(|(k, _)| *k).collect();
    keys.sort_unstable();
    keys.dedup();
    let missing_scan: Vec<i64> =
        (1..=total).filter(|k| !keys.binary_search(k).is_ok()).collect();
    assert!(
        missing_scan.is_empty(),
        "F-1 竞态回归失败：scan 缺失 {} 行 {:?}",
        missing_scan.len(),
        &missing_scan[..missing_scan.len().min(10)]
    );

    let missing_get: Vec<i64> = (1..=total)
        .filter(|k| StorageBackend::get(&be, table, *k).unwrap().is_none())
        .collect();
    assert!(
        missing_get.is_empty(),
        "F-1 竞态回归失败：点查缺失 {} 行 {:?}",
        missing_get.len(),
        &missing_get[..missing_get.len().min(10)]
    );
    println!("[race] PASS：{} 行在 {} 轮并发 compact 下零丢失", total, 6);
}
