//! 工业级对标压测（上线前必做）
//!
//! 5 个测试场景，模拟真实生产环境：
//! 1. 读写混合（70%读+30%写）P99 延迟
//! 2. fsync 风暴（OnFlush vs WriteThrough vs GroupCommit）
//! 3. 5000万行内存压力
//! 4. 异常恢复（kill -9 + 重启验证）
//! 5. 1亿行持续写入吞吐曲线
//!
//! 运行：
//!   cargo bench --features manual-bench --bench industrial_stress_bench -- [子命令]
//!   子命令: 5 (1亿行写入), all (全部), 留空=全部

use std::time::Instant;

// ─────────────────────── 工具函数 ───────────────────────

/// Windows 进程内存占用（峰值工作 set，MB）
#[cfg(windows)]
fn peak_memory_mb() -> u64 {
    #[link(name = "psapi")]
    unsafe extern "system" {
        fn GetProcessMemoryInfo(
            process: isize,
            meminfo: *mut PROCESS_MEMORY_COUNTERS,
            cb: u32,
        ) -> i32;
    }
    #[repr(C)]
    #[derive(Default)]
    struct PROCESS_MEMORY_COUNTERS {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: u64,
        working_set_size: u64,
        quota_peak_paged_pool_usage: u64,
        quota_paged_pool_usage: u64,
        quota_peak_non_paged_pool_usage: u64,
        quota_non_paged_pool_usage: u64,
        pagefile_usage: u64,
        peak_pagefile_usage: u64,
    }
    unsafe {
        let mut mi = PROCESS_MEMORY_COUNTERS::default();
        mi.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let _ = GetProcessMemoryInfo(-1, &mut mi as *mut _, mi.cb);
        mi.peak_working_set_size / (1024 * 1024)
    }
}

#[cfg(not(windows))]
fn peak_memory_mb() -> u64 {
    0
}

fn current_memory_mb() -> u64 {
    peak_memory_mb()
}

fn fmt_bytes(b: u64) -> String {
    if b >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", b as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if b >= 1024 * 1024 {
        format!("{:.0} MB", b as f64 / (1024.0 * 1024.0))
    } else if b >= 1024 {
        format!("{:.0} KB", b as f64 / 1024.0)
    } else {
        format!("{} B", b)
    }
}

// ─────────────────────── 子命令分发 ───────────────────────

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("all");

    println!("╔════════════════════════════════════════════════════╗");
    println!("║   PKS-DB 工业级对标压测（上线前必做）              ║");
    println!("╚════════════════════════════════════════════════════╝");
    println!("硬件: {} | 内存峰值起点: {} MB\n", cpu_info(), current_memory_mb());

    match cmd {
        "1" | "mixed" => test1_read_write_mixed(),
        "2" | "fsync" => test2_fsync_storm(),
        "3" | "mem" => test3_memory_pressure(),
        "4" | "crash" => test4_crash_recovery(),
        "5" | "write100m" => test5_write_100m(),
        "all" => {
            test1_read_write_mixed();
            test2_fsync_storm();
            test3_memory_pressure();
            test4_crash_recovery();
            test5_write_100m();
        }
        other => {
            eprintln!("未知子命令: {} | 可用: 1(mixed) 2(fsync) 3(mem) 4(crash) 5(write100m) all", other);
        }
    }
}

fn cpu_info() -> String {
    #[cfg(windows)]
    {
        // 简单获取环境变量形式的核数提示
        let n = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(0);
        format!("{} 逻辑核", n)
    }
    #[cfg(not(windows))]
    {
        "?".to_string()
    }
}

// ─────────────────────── 测试一：读写混合 P99 延迟 ───────────────────────
//
// 8 写线程（Update）+ 16 读线程（Select 点查），持续 N 秒。
// 记录每次操作延迟，计算 P50/P95/P99。

#[cfg(feature = "manual-bench")]
mod test1 {
    use super::*;
    use pks_db::PksDb;
    use pks_db::entity::{EntityDef, FieldDef, FieldType};
    use pks_db::protocol::{DsqpOperation, DsqpRequest};
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Barrier};
    use std::thread;
    use std::time::{Duration, Instant};

    const MAX_SAMPLES: usize = 50_000; // 每线程最多记录延迟样本数

    /// 百分位数计算（输入需已排序）
    fn percentile(sorted: &[u64], p: f64) -> u64 {
        if sorted.is_empty() {
            return 0;
        }
        let idx = ((sorted.len() as f64 - 1.0) * p / 100.0).round() as usize;
        sorted[idx.min(sorted.len() - 1)]
    }

    pub fn run() {
        println!("\n┌──────────────────────────────────────────────────┐");
        println!("│ 测试一：读写混合（70%读 + 30%写）P99 延迟        │");
        println!("│ 引擎: PksDb memory (BitcaskBackend)              │");
        println!("└──────────────────────────────────────────────────┘");

        let warmup_rows: usize = 2_000_000; // 预热 200 万行
        let n_writers = 8;
        let n_readers = 16;
        let duration = Duration::from_secs(20);

        let db = Arc::new(PksDb::open_memory().expect("open_memory 失败"));

        // 建表
        let entity = EntityDef {
            table_name: "mix".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "counter".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "val".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        db.create_table(entity).expect("create_table 失败");

        // ── 预热：多线程并行批量插入 ──
        println!("预热: {} 线程并行插入 {} 行...", n_writers, warmup_rows);
        let warmup_start = Instant::now();
        let barrier = Arc::new(Barrier::new(n_writers));
        let per_thread = warmup_rows / n_writers;
        let mut handles = vec![];
        for t in 0..n_writers {
            let db_c = db.clone();
            let bc = barrier.clone();
            handles.push(thread::spawn(move || {
                bc.wait();
                let mut chunk: Vec<DsqpRequest> = Vec::with_capacity(500);
                for i in 0..per_thread {
                    let id = (t * per_thread + i) as i64;
                    chunk.push(DsqpRequest {
                        operation: DsqpOperation::Insert,
                        table: "mix".into(),
                        data: json!({"id": id, "counter": 0i64, "val": id.wrapping_mul(7)}),
                        ..Default::default()
                    });
                    if chunk.len() >= 500 {
                        let _ = db_c.execute_batch(&chunk);
                        chunk.clear();
                    }
                }
                if !chunk.is_empty() {
                    let _ = db_c.execute_batch(&chunk);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let warmup_elapsed = warmup_start.elapsed();
        println!(
            "预热完成: {:.2}s ({:.0} rows/s)\n",
            warmup_elapsed.as_secs_f64(),
            warmup_rows as f64 / warmup_elapsed.as_secs_f64()
        );

        // ── 并发读写测试 ──
        let stop = Arc::new(AtomicBool::new(false));
        let write_count = Arc::new(AtomicU64::new(0));
        let read_count = Arc::new(AtomicU64::new(0));
        let barrier = Arc::new(Barrier::new(n_writers + n_readers));

        let mut handles = vec![];

        // 8 写线程：随机 Update
        for _ in 0..n_writers {
            let db_c = db.clone();
            let stop_c = stop.clone();
            let wc = write_count.clone();
            let bc = barrier.clone();
            handles.push(thread::spawn(move || {
                let mut latencies: Vec<u64> = Vec::with_capacity(MAX_SAMPLES);
                let mut rng = 12345u64;
                bc.wait();
                while !stop_c.load(Ordering::Relaxed) {
                    // 简单 xorshift PRNG
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    let id = (rng % warmup_rows as u64) as i64;

                    let start = Instant::now();
                    let _ = db_c.execute(&DsqpRequest {
                        operation: DsqpOperation::Update,
                        table: "mix".into(),
                        data: json!({"counter": (rng % 1000) as i64}),
                        filters: HashMap::from([("id".to_string(), json!(id))]),
                        ..Default::default()
                    });
                    let elapsed = start.elapsed().as_nanos() as u64;
                    wc.fetch_add(1, Ordering::Relaxed);
                    if latencies.len() < MAX_SAMPLES {
                        latencies.push(elapsed);
                    }
                }
                latencies
            }));
        }

        // 16 读线程：随机 Select 点查
        for _ in 0..n_readers {
            let db_c = db.clone();
            let stop_c = stop.clone();
            let rc = read_count.clone();
            let bc = barrier.clone();
            handles.push(thread::spawn(move || {
                let mut latencies: Vec<u64> = Vec::with_capacity(MAX_SAMPLES);
                let mut rng = 67890u64;
                bc.wait();
                while !stop_c.load(Ordering::Relaxed) {
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    let id = (rng % warmup_rows as u64) as i64;

                    let start = Instant::now();
                    let _ = db_c.execute(&DsqpRequest {
                        operation: DsqpOperation::Select,
                        table: "mix".into(),
                        filters: HashMap::from([("id".to_string(), json!(id))]),
                        ..Default::default()
                    });
                    let elapsed = start.elapsed().as_nanos() as u64;
                    rc.fetch_add(1, Ordering::Relaxed);
                    if latencies.len() < MAX_SAMPLES {
                        latencies.push(elapsed);
                    }
                }
                latencies
            }));
        }

        // 运行指定时长
        thread::sleep(duration);
        stop.store(true, Ordering::Relaxed);

        // 收集结果
        let mut all_write_lat: Vec<u64> = Vec::new();
        let mut all_read_lat: Vec<u64> = Vec::new();
        let mut idx = 0;
        for h in handles {
            let lat = h.join().unwrap();
            if idx < n_writers {
                all_write_lat.extend(lat);
            } else {
                all_read_lat.extend(lat);
            }
            idx += 1;
        }

        let total_w = write_count.load(Ordering::Relaxed);
        let total_r = read_count.load(Ordering::Relaxed);

        all_write_lat.sort_unstable();
        all_read_lat.sort_unstable();

        let w_p50 = percentile(&all_write_lat, 50.0);
        let w_p95 = percentile(&all_write_lat, 95.0);
        let w_p99 = percentile(&all_write_lat, 99.0);
        let r_p50 = percentile(&all_read_lat, 50.0);
        let r_p95 = percentile(&all_read_lat, 95.0);
        let r_p99 = percentile(&all_read_lat, 99.0);

        println!("=== 测试一结果（{}s 并发）===", duration.as_secs());
        println!(
            "写线程 x{}: 总 {} 次 Update | {:.0} ops/s",
            n_writers,
            total_w,
            total_w as f64 / duration.as_secs_f64()
        );
        println!(
            "读线程 x{}: 总 {} 次 Select | {:.0} ops/s",
            n_readers,
            total_r,
            total_r as f64 / duration.as_secs_f64()
        );
        println!("\n写入延迟（Update）:");
        println!("  P50: {:>8.2} µs", w_p50 as f64 / 1000.0);
        println!("  P95: {:>8.2} µs", w_p95 as f64 / 1000.0);
        println!("  P99: {:>8.2} µs", w_p99 as f64 / 1000.0);
        println!("\n读取延迟（Select 点查）:");
        println!("  P50: {:>8.2} µs", r_p50 as f64 / 1000.0);
        println!("  P95: {:>8.2} µs", r_p95 as f64 / 1000.0);
        println!("  P99: {:>8.2} µs", r_p99 as f64 / 1000.0);
        println!("峰值内存: {} MB", current_memory_mb());

        let w_pass = w_p99 < 50_000; // 50µs
        let r_pass = r_p99 < 100_000; // 100µs
        println!(
            "\n{} 写入 P99 < 50µs → {:.1}µs",
            if w_pass { "✅" } else { "❌" },
            w_p99 as f64 / 1000.0
        );
        println!(
            "{} 读取 P99 < 100µs → {:.1}µs",
            if r_pass { "✅" } else { "❌" },
            r_p99 as f64 / 1000.0
        );
    }
}

#[cfg(feature = "manual-bench")]
fn test1_read_write_mixed() {
    test1::run();
}

#[cfg(not(feature = "manual-bench"))]
fn test1_read_write_mixed() {
    eprintln!("测试一需要 --features manual-bench");
}

// ─────────────────────── 测试二：fsync 风暴 ───────────────────────
//
// 对比 4 种 SyncPolicy 的写入吞吐，验证持久化开销。

#[cfg(feature = "manual-bench")]
mod test2 {
    use super::*;
    use pks_db::storage::bitcask::engine::PksEngine;
    use pks_db::storage::bitcask::journal::SyncPolicy;

    pub fn run() {
        println!("\n┌──────────────────────────────────────────────────┐");
        println!("│ 测试二：fsync 风暴（SyncPolicy 对比）            │");
        println!("│ 引擎: PksEngine (Bitcask journal)                │");
        println!("└──────────────────────────────────────────────────┘");

        // 使用项目本地目录避免 Windows temp 权限问题
        let base_dir = std::path::PathBuf::from("./target/bench-fsync");
        let value: Vec<u8> = (0..50u8).collect(); // 50 字节 value

        // 不同 policy 用不同行数（WriteThrough 每条 fsync 极慢）
        let cases: &[(&str, SyncPolicy, usize)] = &[
            ("OnFlush", SyncPolicy::OnFlush, 5_000_000),
            ("AsyncFlush", SyncPolicy::AsyncFlush, 5_000_000),
            ("GroupCommit(64)", SyncPolicy::GroupCommit { max_batch: 64 }, 5_000_000),
            ("WriteThrough", SyncPolicy::WriteThrough, 100_000),
        ];

        let mut results: Vec<(&str, f64, usize)> = Vec::new();

        for (name, policy, n) in cases {
            let dir = base_dir.join(name);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("创建测试目录失败");

            // PksEngine 需要文件路径，不是目录路径
            let db_file = dir.join("bench.pksdb");
            let engine = PksEngine::open_with_policy(&db_file, *policy).expect("open engine 失败");
            engine.create_namespace("bench").expect("create_namespace 失败");

            let mem0 = current_memory_mb();
            let start = Instant::now();
            for i in 0..*n {
                let key = (i as i64).to_be_bytes();
                let _ = engine.insert("bench", &key, &value);
            }
            let _ = engine.flush();
            let elapsed = start.elapsed();
            let mem_peak = current_memory_mb();

            let throughput = *n as f64 / elapsed.as_secs_f64();
            results.push((name, throughput, *n));

            println!(
                "  {:<20} {:>8.2}s  {:>12.0} rows/s  ({} 行, 内存 {}→{} MB)",
                name,
                elapsed.as_secs_f64(),
                throughput,
                sep_thousands(*n),
                mem0,
                mem_peak
            );

            drop(engine);
            let _ = std::fs::remove_dir_all(&dir);
        }

        // 对比汇总
        println!("\n=== 测试二结果 ===");
        if results.len() >= 2 {
            let async_tp = results[0].1; // OnFlush 作为异步基线
            let sync_tp = results.iter().find(|r| r.0 == "WriteThrough").map(|r| r.1).unwrap_or(0.0);
            if sync_tp > 0.0 {
                let ratio = sync_tp / async_tp * 100.0;
                println!("WriteThrough / OnFlush = {:.1}% (fsync 降幅 {:.1}%)", ratio, 100.0 - ratio);
                let pass = ratio >= 50.0;
                println!(
                    "{} 及格线: sync >= 50% async → 实测 {:.1}%",
                    if pass { "✅" } else { "❌" },
                    ratio
                );
            }
        }
    }

    fn sep_thousands(n: usize) -> String {
        let s = n.to_string();
        let mut out = String::with_capacity(s.len() + s.len() / 3);
        for (i, c) in s.chars().rev().enumerate() {
            if i > 0 && i % 3 == 0 {
                out.push(',');
            }
            out.push(c);
        }
        out.chars().rev().collect()
    }
}

#[cfg(feature = "manual-bench")]
fn test2_fsync_storm() {
    test2::run();
}

#[cfg(not(feature = "manual-bench"))]
fn test2_fsync_storm() {
    eprintln!("测试二需要 --features manual-bench");
}

// ─────────────────────── 测试三：5000万行内存压力 ───────────────────────
//
// 持续写入 5000 万行，每 500 万行记录内存占用，观察增长曲线。

#[cfg(feature = "manual-bench")]
mod test3 {
    use super::*;
    use pks_db::storage::bitcask::engine::PksEngine;
    use pks_db::storage::bitcask::journal::SyncPolicy;

    pub fn run() {
        println!("\n┌──────────────────────────────────────────────────┐");
        println!("│ 测试三：5000 万行内存压力（Bitcask 索引膨胀）     │");
        println!("│ 引擎: PksEngine (OnFlush, 内存哈希索引)          │");
        println!("└──────────────────────────────────────────────────┘");

        let total: usize = 50_000_000;
        let segment: usize = 5_000_000;
        let segments = total / segment;

        let dir = std::path::PathBuf::from("./target/bench-mem50m");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建目录失败");

        // PksEngine 需要文件路径
        let db_file = dir.join("bench.pksdb");
        let engine = PksEngine::open_with_policy(&db_file, SyncPolicy::OnFlush).expect("open 失败");
        engine.create_namespace("bench").expect("create_namespace 失败");

        let value: Vec<u8> = (0..50u8).collect();
        let mem0 = current_memory_mb();

        println!(
            "配置: 总 {} 行 | {} 段 × {} | value 50B | 起始内存 {} MB\n",
            sep(total),
            segments,
            sep(segment),
            mem0
        );
        println!(
            "{:>4} {:>12} {:>10} {:>14} {:>12}",
            "段", "累计行", "段耗时", "吞吐(rows/s)", "内存MB"
        );
        println!("{}", "-".repeat(58));

        let global_start = Instant::now();
        for seg in 0..segments {
            let seg_start = Instant::now();
            let base = seg * segment;
            for i in 0..segment {
                let key = ((base + i) as i64).to_be_bytes();
                let _ = engine.insert("bench", &key, &value);
            }
            let _ = engine.flush();
            let elapsed = seg_start.elapsed();
            let tp = segment as f64 / elapsed.as_secs_f64();
            println!(
                "{:>4} {:>12} {:>8.2}s {:>14.0} {:>12}",
                seg + 1,
                sep((seg + 1) * segment),
                elapsed.as_secs_f64(),
                tp,
                current_memory_mb()
            );
        }

        let total_elapsed = global_start.elapsed();
        let mem_peak = current_memory_mb();
        let avg_tp = total as f64 / total_elapsed.as_secs_f64();

        println!("{}", "-".repeat(58));
        println!("\n=== 测试三结果 ===");
        println!("总耗时:   {:.1}s", total_elapsed.as_secs_f64());
        println!("平均吞吐: {:.0} rows/s", avg_tp);
        println!("峰值内存: {} MB (增量 {} MB)", mem_peak, mem_peak - mem0);
        println!(
            "数据量:   {:.1} GB ({} 行 × 50B value + 8B key)",
            (total as f64 * 58.0) / (1024.0 * 1024.0 * 1024.0),
            sep(total)
        );
        println!(
            "每行内存: {:.1} B (索引+元数据均摊)",
            (mem_peak - mem0) as f64 * 1024.0 * 1024.0 / total as f64
        );

        drop(engine);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sep(n: usize) -> String {
        let s = n.to_string();
        let mut out = String::with_capacity(s.len() + s.len() / 3);
        for (i, c) in s.chars().rev().enumerate() {
            if i > 0 && i % 3 == 0 {
                out.push(',');
            }
            out.push(c);
        }
        out.chars().rev().collect()
    }
}

#[cfg(feature = "manual-bench")]
fn test3_memory_pressure() {
    test3::run();
}

#[cfg(not(feature = "manual-bench"))]
fn test3_memory_pressure() {
    eprintln!("测试三需要 --features manual-bench");
}

// ─────────────────────── 测试四：异常恢复（模拟 kill -9）───────────────────────
//
// 写入数据后不调用 flush() 直接 drop engine（模拟进程突然死亡），
// 然后重新打开引擎，验证已持久化的数据是否完整可读。

#[cfg(feature = "manual-bench")]
mod test4 {
    use super::*;
    use pks_db::storage::bitcask::engine::PksEngine;
    use pks_db::storage::bitcask::journal::SyncPolicy;

    pub fn run() {
        println!("\n┌──────────────────────────────────────────────────┐");
        println!("│ 测试四：异常恢复（模拟 kill -9 + 重启验证）      │");
        println!("│ 引擎: PksEngine (GroupCommit + WriteThrough)     │");
        println!("└──────────────────────────────────────────────────┘");

        // ── 场景 A：GroupCommit 模式 — flush 前 crash ──
        println!("\n── 场景 A: GroupCommit(1000) 模式，写入后不 flush 直接 drop ──");
        let result_a = crash_test_groupcommit();

        // ── 场景 B：WriteThrough 模式 — 每条 fsync ──
        println!("\n── 场景 B: WriteThrough 模式，每条 fsync 后 drop ──");
        let result_b = crash_test_writethrough();

        // ── 场景 C：OnFlush + flush() 后 drop — 正常关闭对比 ──
        println!("\n── 场景 C: OnFlush 模式，flush() 后正常 drop（对照组）──");
        let result_c = crash_test_onflush_clean();

        // ── 汇总 ──
        println!("\n=== 测试四结果 ===");
        println!(
            "{:<35} 写入 {:>6} | 恢复 {:>6} | 丢失 {:>6} | 损坏: {}",
            "场景", "行", "行", "行", "?"
        );
        println!("{}", "-".repeat(80));
        for (name, written, recovered, corrupted) in [&result_a, &result_b, &result_c] {
            let lost = written.saturating_sub(*recovered);
            let status = if *corrupted {
                "❌ 损坏"
            } else if lost == 0 {
                "✅ 完整"
            } else {
                "⚠ 丢失"
            };
            println!(
                "{:<35} {:>6} | {:>6} | {:>6} | {} ({})",
                name, written, recovered, lost, status,
                if *corrupted { "数据损坏" } else { "数据完好" }
            );
        }

        let all_pass = !result_a.3 && !result_b.3 && !result_c.3;
        println!(
            "\n{} 数据完整性: {}",
            if all_pass { "✅" } else { "❌" },
            if all_pass { "所有场景数据文件无损坏" } else { "检测到数据损坏" }
        );
    }

    /// GroupCommit 模式：每 1000 条 fsync 一次，crash 时最后一批可能丢失
    fn crash_test_groupcommit() -> (&'static str, usize, usize, bool) {
        let dir = std::path::PathBuf::from("./target/bench-crash-gc");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建目录失败");

        let db_file = dir.join("crash_gc.pksdb");
        let n_writes: usize = 100_000;
        let value: Vec<u8> = (0..50u8).collect();

        let engine = PksEngine::open_with_policy(
            &db_file,
            SyncPolicy::GroupCommit { max_batch: 1000 },
        )
        .expect("open 失败");
        engine.create_namespace("bench").unwrap();

        for i in 0..n_writes {
            let key = (i as i64).to_be_bytes();
            let _ = engine.insert("bench", &key, &value);
        }

        // 不调用 flush()，直接 drop — 模拟 kill -9
        println!(
            "  写入 {} 行（GroupCommit max_batch=1000），不 flush 直接 drop...",
            n_writes
        );
        drop(engine);

        // 重新打开，验证恢复
        let engine2 = PksEngine::open(&db_file).expect("重启 open 失败");
        let mut recovered = 0usize;
        let mut corrupted = false;

        for i in 0..n_writes {
            let key = (i as i64).to_be_bytes();
            match engine2.get("bench", &key) {
                Ok(Some(v)) => {
                    recovered += 1;
                    if v != value {
                        corrupted = true;
                        eprintln!("  ❌ key {} 数据损坏!", i);
                    }
                }
                Ok(None) => {} // 丢失（GroupCommit 未 fsync 的最后一批）
                Err(e) => {
                    corrupted = true;
                    eprintln!("  ❌ key {} 读取错误: {}", i, e);
                }
            }
        }

        println!(
            "  恢复 {}/{} 行 (丢失 {} 行)",
            recovered,
            n_writes,
            n_writes.saturating_sub(recovered)
        );

        drop(engine2);
        let _ = std::fs::remove_dir_all(&dir);
        ("A: GroupCommit(1000) crash", n_writes, recovered, corrupted)
    }

    /// WriteThrough 模式：每条 fsync，crash 后应 0 丢失
    fn crash_test_writethrough() -> (&'static str, usize, usize, bool) {
        let dir = std::path::PathBuf::from("./target/bench-crash-wt");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建目录失败");

        let db_file = dir.join("crash_wt.pksdb");
        let n_writes: usize = 10_000; // WriteThrough 慢，只写 1 万
        let value: Vec<u8> = (0..50u8).collect();

        let engine =
            PksEngine::open_with_policy(&db_file, SyncPolicy::WriteThrough).expect("open 失败");
        engine.create_namespace("bench").unwrap();

        for i in 0..n_writes {
            let key = (i as i64).to_be_bytes();
            let _ = engine.insert("bench", &key, &value);
        }

        // 不调用 flush()，直接 drop — 但 WriteThrough 每条已 fsync
        println!(
            "  写入 {} 行（WriteThrough 每条 fsync），不 flush 直接 drop...",
            n_writes
        );
        drop(engine);

        let engine2 = PksEngine::open(&db_file).expect("重启 open 失败");
        let mut recovered = 0usize;
        let mut corrupted = false;

        for i in 0..n_writes {
            let key = (i as i64).to_be_bytes();
            match engine2.get("bench", &key) {
                Ok(Some(v)) => {
                    recovered += 1;
                    if v != value {
                        corrupted = true;
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    corrupted = true;
                }
            }
        }

        println!(
            "  恢复 {}/{} 行 (丢失 {} 行)",
            recovered,
            n_writes,
            n_writes.saturating_sub(recovered)
        );

        drop(engine2);
        let _ = std::fs::remove_dir_all(&dir);
        ("B: WriteThrough crash", n_writes, recovered, corrupted)
    }

    /// OnFlush + flush() — 正常关闭对照组
    fn crash_test_onflush_clean() -> (&'static str, usize, usize, bool) {
        let dir = std::path::PathBuf::from("./target/bench-crash-clean");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建目录失败");

        let db_file = dir.join("crash_clean.pksdb");
        let n_writes: usize = 500_000;
        let value: Vec<u8> = (0..50u8).collect();

        let engine =
            PksEngine::open_with_policy(&db_file, SyncPolicy::OnFlush).expect("open 失败");
        engine.create_namespace("bench").unwrap();

        for i in 0..n_writes {
            let key = (i as i64).to_be_bytes();
            let _ = engine.insert("bench", &key, &value);
        }
        let _ = engine.flush(); // 正常 flush

        println!(
            "  写入 {} 行（OnFlush + flush），正常关闭...",
            n_writes
        );
        drop(engine);

        let engine2 = PksEngine::open(&db_file).expect("重启 open 失败");
        let mut recovered = 0usize;
        let mut corrupted = false;

        for i in 0..n_writes {
            let key = (i as i64).to_be_bytes();
            match engine2.get("bench", &key) {
                Ok(Some(v)) => {
                    recovered += 1;
                    if v != value {
                        corrupted = true;
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    corrupted = true;
                }
            }
        }

        println!(
            "  恢复 {}/{} 行 (丢失 {} 行)",
            recovered,
            n_writes,
            n_writes.saturating_sub(recovered)
        );

        drop(engine2);
        let _ = std::fs::remove_dir_all(&dir);
        ("C: OnFlush+flush 正常关闭", n_writes, recovered, corrupted)
    }
}

#[cfg(feature = "manual-bench")]
fn test4_crash_recovery() {
    test4::run();
}

#[cfg(not(feature = "manual-bench"))]
fn test4_crash_recovery() {
    eprintln!("测试四需要 --features manual-bench");
}

// ─────────────────────── 测试五：1亿行持续写入吞吐曲线 ───────────────────────
//
// 验证 ColumnarTable insert_batch_compact 在长期运行中是否线性退化。
// 每段写入固定行数，记录瞬时吞吐，输出性能曲线。

#[cfg(feature = "manual-bench")]
mod test5 {
    use super::*;
    use pks_db::storage::columnar_store::table::{ColumnDef, ColumnarSchema, ColumnarTable};
    use pks_db::storage::columnar_store::types::{ColumnType, ColumnValue};

    pub fn run() {
        println!("\n┌──────────────────────────────────────────────────┐");
        println!("│ 测试五：1 亿行持续写入吞吐曲线                   │");
        println!("│ 引擎: ColumnarTable (insert_batch_compact)       │");
        println!("└──────────────────────────────────────────────────┘");

        let total: usize = 100_000_000; // 1 亿行
        let segment: usize = 5_000_000; // 每段 500 万
        let segments = total / segment;
        let batch_size: usize = 200_000; // 单批 20 万行

        // 4 列 I64（更贴近真实表）
        let schema = ColumnarSchema {
            table_name: "stress100m".into(),
            columns: vec![
                ColumnDef { name: "id".into(), col_type: ColumnType::I64, nullable: false, dim: None},
                ColumnDef { name: "uid".into(), col_type: ColumnType::I64, nullable: false, dim: None},
                ColumnDef { name: "score".into(), col_type: ColumnType::I64, nullable: false, dim: None},
                ColumnDef { name: "ts".into(), col_type: ColumnType::I64, nullable: false, dim: None},
            ],
        };

        let mut table = ColumnarTable::new(schema);
        let mem0 = current_memory_mb();

        println!(
            "配置: 总 {} 行 | {} 段 × {} 行 | 单批 {} 行 | 4 列 I64",
            fmt_total(total),
            segments,
            fmt_total(segment),
            fmt_total(batch_size)
        );
        println!("起始内存: {} MB\n", mem0);
        println!(
            "{:>4} {:>12} {:>12} {:>14} {:>10}",
            "段", "累计行", "段耗时", "吞吐(rows/s)", "内存MB"
        );
        println!("{}", "-".repeat(58));

        let mut throughputs: Vec<f64> = Vec::with_capacity(segments);
        let global_start = Instant::now();
        let mut global_offset: i64 = 0;

        for seg in 0..segments {
            let seg_start = Instant::now();
            let batches_in_seg = segment / batch_size;

            for _ in 0..batches_in_seg {
                // 生成一批 compact 行（按列序）
                let rows: Vec<Vec<ColumnValue>> = (0..batch_size)
                    .map(|i| {
                        let n = global_offset + i as i64;
                        vec![
                            ColumnValue::I64(n),
                            ColumnValue::I64(n.wrapping_mul(2654435761)),
                            ColumnValue::I64(n % 1000),
                            ColumnValue::I64(n),
                        ]
                    })
                    .collect();

                table.insert_batch_compact(rows);
                global_offset += batch_size as i64;
            }

            let seg_elapsed = seg_start.elapsed();
            let throughput = segment as f64 / seg_elapsed.as_secs_f64();
            throughputs.push(throughput);
            let cumulative = (seg + 1) * segment;
            println!(
                "{:>4} {:>12} {:>10.2} s {:>14.0} {:>10}",
                seg + 1,
                fmt_total(cumulative),
                seg_elapsed.as_secs_f64(),
                throughput,
                current_memory_mb()
            );
        }

        let total_elapsed = global_start.elapsed();
        let avg = total as f64 / total_elapsed.as_secs_f64();
        let min = throughputs.iter().cloned().fold(f64::INFINITY, f64::min);
        let max = throughputs.iter().cloned().fold(0.0, f64::max);
        let mem_peak = current_memory_mb();

        println!("{}", "-".repeat(58));
        println!("\n=== 测试五结果 ===");
        println!("总耗时:    {:.2} s", total_elapsed.as_secs_f64());
        println!("平均吞吐:  {:.0} rows/s", avg);
        println!("最低瞬时:  {:.0} rows/s ({:.1}% 平均)", min, min / avg * 100.0);
        println!("最高瞬时:  {:.0} rows/s", max);
        println!("波动率:    {:.1}% (最低/平均)", (avg - min) / avg * 100.0);
        println!("峰值内存:  {} MB (增量 {} MB)", mem_peak, mem_peak - mem0);
        println!("数据量:    {} (4×I64×{}行)", fmt_bytes(4 * 8 * total as u64), fmt_total(total));

        let pass = avg >= 5_500_000.0;
        println!(
            "\n{} 及格线 5.5M rows/s → 实测 {:.0} rows/s",
            if pass { "✅ 通过" } else { "❌ 未达" },
            avg
        );
    }

    fn fmt_total(n: usize) -> String {
        if n >= 1_000_000 {
            format!("{}M", n / 1_000_000)
        } else if n >= 1_000 {
            format!("{}K", n / 1_000)
        } else {
            n.to_string()
        }
    }
}

// manual-bench 关闭时的占位
#[cfg(not(feature = "manual-bench"))]
fn test5_write_100m() {
    eprintln!("测试五需要 --features manual-bench");
}

#[cfg(feature = "manual-bench")]
fn test5_write_100m() {
    test5::run();
}
