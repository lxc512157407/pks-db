//! storage 扫描视图丢行——最小稳定复现器（BATCH-46 发现，2026-09-25）。
//!
//! 缺陷：纯 PaxBackend 单线程 insert_binary 直写（无 Raft/无并发），大数据量
//! （~20.5k 行附近，region 边界）后 scan_raw 视图丢连续多行；丢失 key 的
//! 点查 get() 仍可见（数据在 bitcask 未丢）——**scan 合并视图不完整**。
//! 根因锚点：`scan_direct_foreach` 的静默跳过分支（`start >= mmap_len`
//! continue——`ensure_mmap(max_needed)` 失败被 `.ok()` 吞；以及 ns_id/
//! record_type 过滤 continue），错误不上抛、上层 Ok 但行缺失。
//!
//! 本复现器 = 回归锚点：修复后应 PASS（30000 行零缺失 + 点查全可见）。
//! 运行：cargo test --features distributed --test pax_direct_write_diff -- --ignored --nocapture
#![cfg(feature = "distributed")]

use pks_common::entity::entity_def::EntityDef;
use pks_common::entity::field::{FieldDef, FieldType};
use pks_common::wal::{TxnId, WalEntry, WalLsn, WalOpType};
use pks_distributed::storage::binary_codec::decoding::{
    decode_compact_values, encode_compact_values,
};
use pks_distributed::storage::pks_backend::{CompactValue, StorageBackend};

fn run(tag: &str, rounds: usize, batch: usize, check_every: usize) -> (usize, Vec<i64>) {
    let dir = tempfile::tempdir().expect("tmpdir");
    let backend = pks_storage::pax_backend::PaxBackend::open_path(dir.path()).expect("open");
    let table = format!("t_{tag}");
    let entity = EntityDef {
        table_name: table.clone(),
        fields: vec![FieldDef {
            name: "v".into(),
            field_type: FieldType::I64,
            ..Default::default()
        }],
        ..Default::default()
    };
    StorageBackend::create_table(&backend, &entity).expect("create");

    let mut first_missing_round = usize::MAX;
    for r in 0..rounds {
        for i in 0..batch {
            let key = (r * batch + i) as i64 + 1;
            let data = encode_compact_values(&[CompactValue::I64(key)]);
            // 与 soak 完全同构的 WalEntry 构造（lsn 递增占位）
            let _entry = WalEntry::new(
                WalLsn(key as u64),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                table.clone(),
                key,
                data,
            );
            let values = decode_compact_values(&_entry.data);
            backend.insert_binary(&table, key, &values).expect("insert");
        }
        if check_every > 0 && (r + 1) % check_every == 0 {
            let expected = ((r + 1) * batch) as u64;
            let actual = StorageBackend::count(&backend, &table).expect("count");
            if actual != expected {
                first_missing_round = r + 1;
                break;
            }
        }
    }
    // 终局缺失 key
    let rows = backend.scan_raw(&table).expect("scan");
    let mut keys: Vec<i64> = rows.iter().map(|(k, _)| *k).collect();
    keys.sort_unstable();
    let total = (rounds * batch) as i64;
    let missing: Vec<i64> = (1..=total).filter(|k| !keys.binary_search(k).is_ok()).collect();
    // 归因：缺失 key 的点查可见性（区分"真丢"与"scan 视图丢"）
    if !missing.is_empty() {
        let probe: Vec<(i64, bool)> = missing
            .iter()
            .map(|k| (*k, StorageBackend::get(&backend, &table, *k).unwrap().is_some()))
            .collect();
        println!("    归因：缺失 key 的点查可见性 {:?}", &probe[..probe.len().min(10)]);
        // 探针 2：二次 scan（瞬时态 vs 持久态）
        let rows2 = backend.scan_raw(&table).expect("scan #2");
        let keys2: std::collections::HashSet<i64> = rows2.iter().map(|(k, _)| *k).collect();
        let still_missing: Vec<i64> =
            missing.iter().filter(|k| !keys2.contains(*k)).copied().collect();
        println!("    探针2 二次扫描：仍缺失 {} / {}", still_missing.len(), missing.len());
        // 探针 3：范围扫描（scan_range 走 key_index 路径）
        let r0 = missing[0];
        let rr = backend
            .scan_range(&table, r0 - 1, r0 + 1)
            .expect("scan_range");
        println!("    探针3 scan_range[{}..{}] 命中 {} 行 keys={:?}", r0 - 1, r0 + 1, rr.len(), rr.iter().map(|r| r.key).collect::<Vec<_>>());
        // 探针 4：缺失行的引擎侧物证——bitcask 点查 vs 引擎 scan
        {
            let bc = backend.bitcask_diag();
            let get_probe: Vec<(i64, bool)> = missing
                .iter()
                .map(|k| {
                    (
                        *k,
                        pks_common::storage_backend::StorageBackend::get(bc, &table, *k)
                            .unwrap()
                            .is_some(),
                    )
                })
                .collect();
            println!("    探针4a bitcask 点查：{:?}", &get_probe[..get_probe.len().min(6)]);
            let bit_rows =
                pks_common::storage_backend::StorageBackend::scan_raw(bc, &table)
                    .expect("bitcask scan_raw");
            let bit_keys: std::collections::HashSet<i64> =
                bit_rows.iter().map(|(k, _)| *k).collect();
            let in_bit_scan: Vec<bool> = missing
                .iter()
                .map(|k| bit_keys.contains(k))
                .collect();
            println!(
                "    探针4b bitcask scan_raw 覆盖缺失 key：{:?}（bitcask 总行 {}）",
                &in_bit_scan[..in_bit_scan.len().min(6)],
                bit_rows.len()
            );
        }
    }
    (first_missing_round, missing)
}

#[test]
#[ignore = "回归锚点：scan 视图丢行缺陷（修复前 expected fail，修复后 PASS）"]
fn scan_view_loss_regression() {
    // F-1 诊断：开 tracing 捕获 GC/compact/rotate 事件（定位后台动作时间线）
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "pks_bitcask=info,pks_storage=info".into()),
        )
        .with_test_writer()
        .try_init();

    // 主锚点：3000 轮 × 10 = 30000 行（历次复现丢失区间 20496-21006）
    let (fmr, miss) = run("reg", 3000, 10, 0);
    println!(
        "[REG 30000] first_fail_round={} missing={} {:?}",
        fmr,
        miss.len(),
        &miss[..miss.len().min(10)]
    );
    assert!(
        miss.is_empty(),
        "scan_raw 视图丢行缺陷复现（缺失 {} 行：{:?}）——修复后本测试应 PASS",
        miss.len(),
        &miss[..miss.len().min(10)]
    );
}
