//! DSQP 端到端吞吐基准
//!
//! 测的是**完整链路**：DSQP JSON 请求 → PksDb::execute() → 校验/RLS/钩子 → 存储 → 可读写
//! 而非裸 PaxBackend::insert_many（那是存储层微基准，跳过了所有业务逻辑）。
//!
//! 这是 PKS-DB 的真正性能卖点：
//!   - DSQP 直译，无 SQL 解析开销
//!   - 批量 insert_many 单次 journal append
//!   - 从请求到可读写的完整延迟
//!
//! 运行方式：
//!   cargo bench --features manual-bench --bench dsqp_e2e_bench -- --nocapture
//!
//! 报告输出到 benches/reports/dsqp_e2e_report.md

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use serde_json::{json, Value};

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;

const WARMUP: usize = 2;
const ITERS: usize = 5;
const REPORT_DIR: &str = "benches/reports";

// ════════════════════════════════════════════════════════════════
// 结果结构
// ════════════════════════════════════════════════════════════════

struct BenchResult {
    label: String,
    engine: String, // "bitcask" 或 "pax"
    rows: usize,
    cols: usize,
    batch_size: usize,
    median_ns: f64,  // 纳秒
    rows_per_sec: f64, // rows/s
    p99_ns: f64,     // P99 延迟
}

// ════════════════════════════════════════════════════════════════
// 工具
// ════════════════════════════════════════════════════════════════

fn ops_per_sec(nanos: f64, n: usize) -> f64 {
    if nanos <= 0.0 {
        return 0.0;
    }
    n as f64 / nanos * 1_000_000_000.0
}

/// 取中位数
fn median(times: &mut Vec<f64>) -> f64 {
    times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    times[times.len() / 2]
}

/// 取 P99
fn percentile(times: &mut Vec<f64>, p: f64) -> f64 {
    times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = ((times.len() as f64) * p / 100.0).ceil() as usize;
    times[idx.saturating_sub(1).min(times.len() - 1)]
}

/// 格式化数字带千位分隔（如 1234567 → "1,234,567"）
fn fmt_num(n: f64) -> String {
    let s = format!("{:.0}", n);
    let bytes = s.as_bytes();
    let mut result = String::new();
    let len = bytes.len();
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            result.push(',');
        }
        result.push(b as char);
    }
    result
}

/// 构造测试 schema（3 列：id I64 + val I64 + score F64）
fn make_schema_3col(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "val".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "score".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 构造一行 DSQP data（3 列）→ JSON Value
fn make_row_3col(id: i64) -> Value {
    json!({
        "id": id,
        "val": id * 2,
        "score": id as f64 * 0.1
    })
}

// ════════════════════════════════════════════════════════════════
// 核心基准：DSQP 端到端 INSERT（单条逐行）
// ════════════════════════════════════════════════════════════════

/// 测的是：每行单独发一个 DsqpRequest（最真实的客户端行为）
fn bench_dsqp_insert_single(
    db: &PksDb,
    n_rows: usize,
    table: &str,
) -> BenchResult {
    let mut all_times = Vec::new();

    // warmup
    for i in 0..(WARMUP * 100) {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table.into(),
            data: make_row_3col(i as i64 + 1_000_000),
            ..Default::default()
        });
    }

    // measure
    for iter in 0..ITERS {
        for i in 0..n_rows {
            let t0 = Instant::now();
            let _ = db.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: table.into(),
                data: make_row_3col(i as i64 + (iter as i64 + 1) * 1_000_000),
                ..Default::default()
            });
            all_times.push(t0.elapsed().as_nanos() as f64);
        }
    }

    let mut times = all_times.clone();
    let med = median(&mut times);
    let p99 = percentile(&mut all_times, 99.0);

    BenchResult {
        label: "DSQP INSERT 单条（端到端）".into(),
        engine: "bitcask".into(),
        rows: n_rows,
        cols: 3,
        batch_size: 1,
        median_ns: med,
        rows_per_sec: 1_000_000_000.0 / med,
        p99_ns: p99,
    }
}

// ════════════════════════════════════════════════════════════════
// 核心基准：DSQP 端到端 SELECT（点查）
// ════════════════════════════════════════════════════════════════

fn bench_dsqp_select_point(db: &PksDb, n_rows: usize, table: &str) -> BenchResult {
    // 预插数据
    for i in 0..n_rows {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table.into(),
            data: make_row_3col(i as i64),
            ..Default::default()
        });
    }

    // warmup
    for i in 0..(WARMUP * 100) {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.into(),
            filters: HashMap::from([(
                table.into(),
                json!({"id": i % n_rows}),
            )]),
            ..Default::default()
        });
    }

    let mut all_times = Vec::new();
    for _iter in 0..ITERS {
        for i in 0..n_rows {
            let t0 = Instant::now();
            let _ = db.execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: table.into(),
                filters: HashMap::from([(
                    table.into(),
                    json!({"id": i}),
                )]),
                ..Default::default()
            });
            all_times.push(t0.elapsed().as_nanos() as f64);
        }
    }

    let mut times = all_times.clone();
    let med = median(&mut times);
    let p99 = percentile(&mut all_times, 99.0);

    BenchResult {
        label: "DSQP SELECT 点查（端到端）".into(),
        engine: "bitcask".into(),
        rows: n_rows,
        cols: 3,
        batch_size: 1,
        median_ns: med,
        rows_per_sec: 1_000_000_000.0 / med,
        p99_ns: p99,
    }
}

// ════════════════════════════════════════════════════════════════
// 核心基准：DSQP 端到端 UPDATE
// ════════════════════════════════════════════════════════════════

fn bench_dsqp_update(db: &PksDb, n_rows: usize, table: &str) -> BenchResult {
    // 预插数据
    for i in 0..n_rows {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table.into(),
            data: make_row_3col(i as i64),
            ..Default::default()
        });
    }

    // warmup
    for i in 0..(WARMUP * 100) {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Update,
            table: table.into(),
            key: Some((i % n_rows) as i64),
            data: json!({"val": 999}),
            ..Default::default()
        });
    }

    let mut all_times = Vec::new();
    for _iter in 0..ITERS {
        for i in 0..n_rows {
            let t0 = Instant::now();
            let _ = db.execute(&DsqpRequest {
                operation: DsqpOperation::Update,
                table: table.into(),
                key: Some(i as i64),
                data: json!({"val": i}),
                ..Default::default()
            });
            all_times.push(t0.elapsed().as_nanos() as f64);
        }
    }

    let mut times = all_times.clone();
    let med = median(&mut times);
    let p99 = percentile(&mut all_times, 99.0);

    BenchResult {
        label: "DSQP UPDATE 单条（端到端）".into(),
        engine: "bitcask".into(),
        rows: n_rows,
        cols: 3,
        batch_size: 1,
        median_ns: med,
        rows_per_sec: 1_000_000_000.0 / med,
        p99_ns: p99,
    }
}

// ════════════════════════════════════════════════════════════════
// 核心基准：DSQP 批量 INSERT（data 数组）
// ════════════════════════════════════════════════════════════════

fn bench_dsqp_insert_batch(
    db: &PksDb,
    batch_size: usize,
    table: &str,
) -> BenchResult {
    // 超大批量自适应：避免内存爆炸 + 构造耗时过长
    let (n_batches, warmup, iters) = if batch_size >= 1_000_000 {
        (1, 0, 1) // 超大批量：单次测量（构造 Vec 本身就几十秒）
    } else if batch_size >= 100_000 {
        (3, 1, 2)
    } else {
        (10, WARMUP, ITERS)
    };

    let mut all_times = Vec::new();

    let mut global_id = 0i64;
    for iter in 0..(warmup + iters) {
        for _b in 0..n_batches {
            // 构造 batch 数组
            let batch: Vec<Value> = (0..batch_size)
                .map(|_| {
                    let row = make_row_3col(global_id);
                    global_id += 1;
                    row
                })
                .collect();

            let t0 = Instant::now();
            let _ = db.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: table.into(),
                data: Value::Array(batch),
                ..Default::default()
            });
            let elapsed = t0.elapsed().as_nanos() as f64;
            if iter >= warmup {
                all_times.push(elapsed);
            }
        }
    }

    let mut times = all_times.clone();
    let med = median(&mut times);
    let p99 = percentile(&mut all_times, 99.0);

    BenchResult {
        label: format!("DSQP INSERT 批量 batch={}（端到端）", batch_size),
        engine: "bitcask".into(),
        rows: batch_size,
        cols: 3,
        batch_size,
        median_ns: med,
        rows_per_sec: ops_per_sec(med, batch_size),
        p99_ns: p99,
    }
}

// ════════════════════════════════════════════════════════════════
// 报告生成
// ════════════════════════════════════════════════════════════════

fn write_report(results: &[BenchResult]) {
    let dir = Path::new(REPORT_DIR);
    let _ = fs::create_dir_all(dir);
    let report_path = dir.join("dsqp_e2e_report.md");

    let mut f = fs::File::create(&report_path).expect("无法创建报告文件");

    writeln!(f, "# DSQP 端到端吞吐基准报告\n").unwrap();
    writeln!(
        f,
        "> **测量链路**：DSQP JSON 请求 → PksDb::execute() → 校验/RLS/钩子 → 存储 → 可读写\n"
    )
    .unwrap();
    writeln!(
        f,
        "> 此数字走**完整业务链路**（含 DSQP 解析 + 校验 + 存储），\n"
    )
    .unwrap();
    writeln!(
        f,
        "> 非裸 PaxBackend::insert_many 微基准（后者见 professional_bench）。\n"
    )
    .unwrap();
    writeln!(
        f,
        "> **方法**：WARMUP={} / ITERS={}，中位数 + P99\n",
        WARMUP, ITERS
    )
    .unwrap();
    writeln!(f, "---\n").unwrap();

    // 表格
    writeln!(
        f,
        "| 操作 | 行数 | 列数 | Batch | 中位延迟 (ns) | 吞吐 (rows/s) | P99 (ns) |"
    )
    .unwrap();
    writeln!(
        f,
        "|------|------|------|-------|--------------|--------------|----------|"
    )
    .unwrap();
    for r in results {
        writeln!(
            f,
            "| {} | {} | {} | {} | {:.0} | {} | {:.0} |",
            r.label, r.rows, r.cols, r.batch_size, r.median_ns, fmt_num(r.rows_per_sec), r.p99_ns
        )
        .unwrap();
    }

    writeln!(f, "\n---\n").unwrap();
    writeln!(f, "## 测量条件\n").unwrap();
    writeln!(
        f,
        "- 引擎：内存模式（无 fsync/WAL 落盘，测的是请求处理路径吞吐）\n"
    )
    .unwrap();
    writeln!(
        f,
        "- 单条操作：每行构造 DsqpRequest + serde_json 序列化 + execute() 完整校验\n"
    )
    .unwrap();
    writeln!(
        f,
        "- 批量 INSERT 走 data 数组路径（insert_many_with_txn 单次 journal append）\n"
    )
    .unwrap();
    writeln!(
        f,
        "- 对比时请使用**同配置**（内存模式 + 相同列数 + 相同 batch）\n"
    )
    .unwrap();

    println!("报告已写入: {}", report_path.display());
}

// ════════════════════════════════════════════════════════════════
// main
// ════════════════════════════════════════════════════════════════

fn main() {
    println!("══════════════════════════════════════════════");
    println!("  DSQP 端到端吞吐基准（完整链路）");
    println!("  测量：DSQP JSON → execute() → 校验 → 存储 → 可读写");
    println!("══════════════════════════════════════════════\n");

    let mut results = Vec::new();

    // ── 1. 单条 INSERT/SELECT/UPDATE（逐行端到端）──
    {
        println!("▶ 场景 1：单条 INSERT（3列，逐行端到端）...");
        let db = PksDb::open_memory().expect("open_memory");
        db.create_table(make_schema_3col("bench_t")).expect("create_table");
        let r = bench_dsqp_insert_single(&db, 1000, "bench_t");
        println!(
            "  中位 {:.0}ns / 吞吐 {} ops/s / P99 {:.0}ns\n",
            r.median_ns, fmt_num(r.rows_per_sec), r.p99_ns
        );
        results.push(r);
    }

    {
        println!("▶ 场景 2：点查 SELECT（3列，1000行预填）...");
        let db = PksDb::open_memory().expect("open_memory");
        db.create_table(make_schema_3col("bench_t")).expect("create_table");
        let r = bench_dsqp_select_point(&db, 1000, "bench_t");
        println!(
            "  中位 {:.0}ns / 吞吐 {} ops/s / P99 {:.0}ns\n",
            r.median_ns, fmt_num(r.rows_per_sec), r.p99_ns
        );
        results.push(r);
    }

    {
        println!("▶ 场景 3：单条 UPDATE（3列，1000行预填）...");
        let db = PksDb::open_memory().expect("open_memory");
        db.create_table(make_schema_3col("bench_t")).expect("create_table");
        let r = bench_dsqp_update(&db, 1000, "bench_t");
        println!(
            "  中位 {:.0}ns / 吞吐 {} ops/s / P99 {:.0}ns\n",
            r.median_ns, fmt_num(r.rows_per_sec), r.p99_ns
        );
        results.push(r);
    }

    // ── 2. 批量 INSERT（不同 batch 大小）──
    for &batch in &[100usize, 1_000, 10_000, 100_000, 1_000_000, 10_000_000] {
        println!("▶ 场景 4：批量 INSERT batch={}（3列）...", batch);
        let db = PksDb::open_memory().expect("open_memory");
        db.create_table(make_schema_3col("bench_batch")).expect("create_table");
        let r = bench_dsqp_insert_batch(&db, batch, "bench_batch");
        println!(
            "  中位 {:.0}ns / 吞吐 {} rows/s / P99 {:.0}ns\n",
            r.median_ns, fmt_num(r.rows_per_sec), r.p99_ns
        );
        results.push(r);
    }

    // ── 3. PaxBackend 引擎对比 ──
    {
        println!("▶ 场景 5：单条 INSERT PaxBackend（3列，列存路径）...");
        let db = PksDb::open_pax_memory().expect("open_pax_memory");
        db.create_table(make_schema_3col("bench_pax")).expect("create_table");
        let mut r = bench_dsqp_insert_single(&db, 1000, "bench_pax");
        r.engine = "pax".into();
        r.label = "DSQP INSERT 单条 PaxBackend（端到端）".into();
        println!(
            "  中位 {:.0}ns / 吞吐 {} ops/s / P99 {:.0}ns\n",
            r.median_ns, fmt_num(r.rows_per_sec), r.p99_ns
        );
        results.push(r);
    }

    // ── 报告 ──
    write_report(&results);

    println!("\n══════════════════════════════════════════════");
    println!("  基准完成，共 {} 个场景", results.len());
    println!("══════════════════════════════════════════════");
}
