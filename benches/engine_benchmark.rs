/// PKS-DB Bitcask 引擎 vs emdb 底层性能对比
/// 结果直接写入 bench_results.txt
use std::io::Write;
use std::time::Instant;

use pks_db::storage::bitcask::engine::PksEngine;

fn make_value(size: usize, seed: u8) -> Vec<u8> {
    (0..size).map(|i| seed.wrapping_add(i as u8)).collect()
}

fn setup_pksdb() -> PksEngine {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("bench").unwrap();
    engine
}

fn setup_emdb() -> emdb::Emdb {
    emdb::Emdb::open_in_memory()
}

struct BenchResult {
    name: String,
    iters: usize,
    us_per_op: f64,
}

fn run_bench<F>(name: &str, iters: usize, f: F) -> BenchResult
where
    F: Fn(),
{
    for _ in 0..iters.min(10) {
        f();
    }
    let start = Instant::now();
    for _ in 0..iters {
        f();
    }
    let us = start.elapsed().as_micros() as f64 / iters as f64;
    BenchResult {
        name: name.to_string(),
        iters,
        us_per_op: us,
    }
}

fn main() {
    let out_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("bench_results.txt");
    let mut f = std::fs::File::create(&out_path).unwrap();

    let header = "\
╔══════════════════════════════════════════════════════════════════════════╗
║         PKS-DB 自研引擎 vs emdb 底层性能对比                            ║
╚══════════════════════════════════════════════════════════════════════════╝";

    writeln!(f, "{}", header).unwrap();
    writeln!(f).unwrap();

    let mut results: Vec<(&str, BenchResult, BenchResult)> = Vec::new();

    // 1. 小 value 插入
    writeln!(f, "── 1. 单条插入 (100 bytes) ──").unwrap();
    let pks = setup_pksdb();
    let r1 = run_bench("pksdb", 10000, || {
        static I: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let i = I.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        pks.insert(
            "bench",
            format!("k{}", i).as_bytes(),
            b"small_value_100b_padding_padding_padding",
        )
        .unwrap();
    });
    let emdb = setup_emdb();
    let r2 = run_bench("emdb", 10000, || {
        static I: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let i = I.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        emdb.insert(
            format!("k{}", i).as_bytes(),
            b"small_value_100b_padding_padding_padding",
        )
        .unwrap();
    });
    results.push(("insert_small_100b", r1, r2));

    // 2. 大 value 插入 (8KB)
    writeln!(f, "── 2. 大 value 插入 (8 KB) ──").unwrap();
    let large = make_value(8192, 0xAB);
    let pks = setup_pksdb();
    let r3 = run_bench("pksdb(kv_separated)", 2000, || {
        static I: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let i = I.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        pks.insert("bench", format!("big{}", i).as_bytes(), &large)
            .unwrap();
    });
    let emdb = setup_emdb();
    let r4 = run_bench("emdb(inline)", 2000, || {
        static I: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let i = I.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        emdb.insert(format!("big{}", i).as_bytes(), large.clone())
            .unwrap();
    });
    results.push(("insert_8kb", r3, r4));

    // 3. 点查 (小 value, 1000 条预插入)
    writeln!(f, "── 3. 点查读取 (小 value, 1000条) ──").unwrap();
    let pks = setup_pksdb();
    for i in 0..1000 {
        pks.insert(
            "bench",
            format!("k{}", i).as_bytes(),
            format!("v{}", i).as_bytes(),
        )
        .unwrap();
    }
    let r5 = run_bench("pksdb", 50000, || {
        static I: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let i = I.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 1000;
        let _ = pks.get("bench", format!("k{}", i).as_bytes()).unwrap();
    });
    let emdb = setup_emdb();
    for i in 0..1000 {
        emdb.insert(format!("k{}", i).as_bytes(), format!("v{}", i).as_bytes())
            .unwrap();
    }
    let r6 = run_bench("emdb", 50000, || {
        static I: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let i = I.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 1000;
        let _ = emdb.get(format!("k{}", i).as_bytes()).unwrap();
    });
    results.push(("get_small", r5, r6));

    // 4. 大 value 读取 (8KB, 100条预插入)
    writeln!(f, "── 4. 大 value 读取 (8 KB, 100条) ──").unwrap();
    let large = make_value(8192, 0xAB);
    let pks = setup_pksdb();
    for i in 0..100 {
        pks.insert("bench", format!("big{}", i).as_bytes(), &large)
            .unwrap();
    }
    let r7 = run_bench("pksdb(kv_separated)", 10000, || {
        static I: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let i = I.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 100;
        let _ = pks.get("bench", format!("big{}", i).as_bytes()).unwrap();
    });
    let emdb = setup_emdb();
    for i in 0..100 {
        emdb.insert(format!("big{}", i).as_bytes(), large.clone())
            .unwrap();
    }
    let r8 = run_bench("emdb(inline)", 10000, || {
        static I: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let i = I.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 100;
        let _ = emdb.get(format!("big{}", i).as_bytes()).unwrap();
    });
    results.push(("get_8kb", r7, r8));

    // 5. 批量插入 (100条/批)
    writeln!(f, "── 5. 批量插入 (100条/批) ──").unwrap();
    let r9 = run_bench("pksdb", 500, || {
        let e = setup_pksdb();
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..100)
            .map(|i| {
                (
                    format!("b{}", i).into_bytes(),
                    format!("v{}", i).into_bytes(),
                )
            })
            .collect();
        e.insert_many("bench", &pairs).unwrap();
    });
    let r10 = run_bench("emdb", 500, || {
        let db = setup_emdb();
        let items: Vec<(Vec<u8>, Vec<u8>)> = (0..100)
            .map(|i| {
                (
                    format!("b{}", i).into_bytes(),
                    format!("v{}", i).into_bytes(),
                )
            })
            .collect();
        db.insert_many(items).unwrap();
    });
    results.push(("batch_100", r9, r10));

    // 6. 连续插入 10000 条
    writeln!(f, "── 6. 连续插入 10000 条 ──").unwrap();
    let start = Instant::now();
    let pks = setup_pksdb();
    for i in 0..10000 {
        pks.insert("bench", format!("k{}", i).as_bytes(), b"v")
            .unwrap();
    }
    let t_pks = start.elapsed().as_micros() as f64 / 10000.0;
    let start = Instant::now();
    let emdb = setup_emdb();
    for i in 0..10000 {
        emdb.insert(format!("k{}", i).as_bytes(), b"v").unwrap();
    }
    let t_emdb = start.elapsed().as_micros() as f64 / 10000.0;
    results.push((
        "insert_10k",
        BenchResult {
            name: "pksdb".into(),
            iters: 10000,
            us_per_op: t_pks,
        },
        BenchResult {
            name: "emdb".into(),
            iters: 10000,
            us_per_op: t_emdb,
        },
    ));

    // 输出结果表
    writeln!(f).unwrap();
    writeln!(
        f,
        "┌────────────────────┬──────────────────┬──────────────────┬────────┐"
    )
    .unwrap();
    writeln!(
        f,
        "│ 测试项             │ pksdb (µs/op)    │ emdb (µs/op)     │ ratio  │"
    )
    .unwrap();
    writeln!(
        f,
        "├────────────────────┼──────────────────┼──────────────────┼────────┤"
    )
    .unwrap();

    for (name, pks_r, emdb_r) in &results {
        let ratio = pks_r.us_per_op / emdb_r.us_per_op;
        let mark = if ratio < 0.9 {
            "P"
        } else if ratio > 1.1 {
            "E"
        } else {
            "-"
        };
        writeln!(
            f,
            "│ {:<18} │ {:>14.1}   │ {:>14.1}   │ {:>5.2}{} │",
            name, pks_r.us_per_op, emdb_r.us_per_op, ratio, mark
        )
        .unwrap();
    }

    writeln!(
        f,
        "└────────────────────┴──────────────────┴──────────────────┴────────┘"
    )
    .unwrap();
    writeln!(f).unwrap();
    writeln!(
        f,
        "ratio = pksdb/emdb, <1.0 表示 pksdb 更快, >1.0 表示 emdb 更快"
    )
    .unwrap();
    writeln!(f, "P = pksdb 显著更快, E = emdb 显著更快, - = 基本持平").unwrap();
    writeln!(f).unwrap();
    writeln!(f, "ops/s 对照:").unwrap();
    for (name, pks_r, emdb_r) in &results {
        writeln!(
            f,
            "  {:<18}  pksdb: {:>10.0} ops/s  emdb: {:>10.0} ops/s",
            name,
            1_000_000.0 / pks_r.us_per_op,
            1_000_000.0 / emdb_r.us_per_op
        )
        .unwrap();
    }

    f.flush().unwrap();
    eprintln!("DONE - results written to bench_results.txt");
}
