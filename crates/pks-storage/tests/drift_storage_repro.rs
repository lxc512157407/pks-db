//! 56-🔴-1 漂移空表——storage 级复现器（BATCH-56）。
//!
//! 分岔实验：router 级复现器（tests/drift_empty_scan_repro.rs，pks-db）已实锤
//! 「表达式投影查询间歇返 0 行、DF 路径、SELECT */COUNT 不中招」。本文件绕过
//! DF/router/executor 全层，直调 PaxBackend 的 scan_columns_pruned（DF 表达式
//! 投影在 storage 侧的同一入口）——若此处也漂移则根因在 storage，若稳定则
//! 根因在 DF 侧（PksScanExec / 统计 / 物理计划层）。
//!
//! 数据形态复刻 slt_good_26：3 表 × 3 行，insert_binary 直写（与 router 落
//! tab 数据同通道），之后纯读循环。
//!
//! 运行：`cargo test -p pks-storage --test drift_storage_repro -- --nocapture --test-threads=1`
//! 迭代量：`DRIFT_ITERS`（默认 2_000_000——storage 直调比 router 快 1~2 个量级）。

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;
use pks_storage::pax_backend::PaxBackend;

fn backend() -> PaxBackend {
    let b = PaxBackend::new();
    for (t, cols) in [
        ("tab0", [("col0", 89i64), ("col1", 91), ("col2", 82)]),
        ("tab1", [("col0", 64), ("col1", 10), ("col2", 57)]),
        ("tab2", [("col0", 7), ("col1", 31), ("col2", 27)]),
    ] {
        let entity = EntityDef {
            table_name: t.into(),
            fields: cols
                .iter()
                .enumerate()
                .map(|(i, (n, _))| FieldDef {
                    name: n.to_string(),
                    field_type: FieldType::I64,
                    primary_key: i == 0,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        b.create_table(&entity).unwrap();
    }
    b
}

/// 与 slt_good_26 同款三行数据（tab0 另两行同形态，逐表插入）
fn seed(b: &PaxBackend) {
    let data: [(&str, [(i64, i64, i64); 3]); 3] = [
        ("tab0", [(89, 91, 82), (35, 97, 1), (24, 86, 33)]),
        ("tab1", [(64, 10, 57), (3, 26, 54), (80, 13, 96)]),
        ("tab2", [(7, 31, 27), (79, 17, 38), (78, 59, 26)]),
    ];
    for (t, rows) in data {
        for (k, (c0, c1, c2)) in rows.iter().enumerate() {
            b.insert_binary(
                t,
                k as i64,
                &[
                    CompactValue::I64(*c0),
                    CompactValue::I64(*c1),
                    CompactValue::I64(*c2),
                ],
            )
            .unwrap();
        }
    }
}

#[test]
fn drift_storage_repro() {
    let b = backend();
    seed(&b);
    // 基线：三表 scan_columns_pruned 部分列（col1+col2，表达式投影同款列集）各 3 行
    for t in ["tab0", "tab1", "tab2"] {
        let names: Vec<String> = ["col1", "col2"].iter().map(|s| s.to_string()).collect();
        let chunks = b.scan_columns_pruned(t, &names, &Default::default()).unwrap();
        let n: usize = chunks.iter().map(|c| c.keys.len()).sum();
        assert_eq!(n, 3, "{t} 基线应为 3 行，得 {n}");
    }
    eprintln!("[repro-st] 基线 OK，开始 storage 级漂移循环");

    let iters: usize = std::env::var("DRIFT_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2_000_000);
    // 探针：部分列（表达式投影）/ 全列（SELECT *）/ keys-only（COUNT）三形态轮换
    let probes: [(&str, &[&str]); 3] = [
        ("tab1", &["col1", "col2"]),
        ("tab1", &["col0", "col1", "col2"]),
        ("tab2", &[]),
    ];
    let mut misses = 0usize;
    for i in 0..iters {
        let (t, cols) = probes[i % probes.len()];
        let names: Vec<String> = cols.iter().map(|s| s.to_string()).collect();
        let n = if cols.is_empty() {
            b.scan_keys_pruned(t, &Default::default())
                .unwrap()
                .iter()
                .map(|c| c.keys.len())
                .sum::<usize>()
        } else {
            b.scan_columns_pruned(t, &names, &Default::default())
                .unwrap()
                .iter()
                .map(|c| c.keys.len())
                .sum::<usize>()
        };
        if n != 3 {
            misses += 1;
            // 现场分层诊断：bitcask 直查（scan_raw 走 bitcask+buffer 合并）/ pax 行路径 / count 三口径对拍
            let bc = b.count(t).unwrap_or(0);
            let row_scan = b.scan(t).map(|r| r.len()).unwrap_or(0);
            let raw = b.scan_raw(t).map(|r| r.len()).unwrap_or(0);
            eprintln!(
                "[repro-st] 🔴 MISS #{misses} @iter {i}: {t} cols={cols:?} → {n} 行（期望 3）| count={bc} scan={row_scan} scan_raw={raw}"
            );
            if misses >= 20 {
                break;
            }
        }
        if i % 500_000 == 0 && i > 0 {
            eprintln!("[repro-st] 进度 {i}/{iters}，miss={misses}");
        }
    }
    eprintln!("[repro-st] 完成：{iters} 迭代 / miss {misses}");
    assert_eq!(misses, 0, "56-🔴-1 storage 级漂移未修：{misses} 次现场");
}
