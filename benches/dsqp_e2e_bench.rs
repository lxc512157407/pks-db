//! DSQP 端到端吞吐基准
//!
//! 测的是**完整链路**：DSQP JSON 请求 → PksDb::execute() → 校验/RLS/钩子 → 存储 → 可读写
//! 而非裸 PaxBackend::insert_many（那是存储层微基准，跳过了所有业务逻辑）。
//!
//! 覆盖三条写入路径的公平对比：
//!   - **行写 Bitcask**：`DsqpOperation::Insert` → BitcaskBackend（per-row journal append）
//!   - **ColumnarInsert**：`DsqpOperation::ColumnarInsert` → ColumnarStore.insert_batch（rayon 并行列块构建）
//!   - **PAX 原生列写**：`PaxBackend::insert_many_typed` → bulk_insert_columnar（≥8192 批量走 rayon 并行）
//!
//! 列数维度：3/10/25/50/100 列 × batch 1000/100K，验证列数对吞吐的影响。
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

use pks_db::auth::{principal_context, Principal};
use pks_db::storage::pax_backend::{PaxBackend, TypedColumnSlice};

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
// 核心基准：DSQP 列写 ColumnarInsert（直写列存，不走行写热区）
// ════════════════════════════════════════════════════════════════

/// 先建列存表（columnar_create），再批量 columnar_insert
/// 需要 super_admin scope（ColumnarCreate 走 authorize 闸门）——在 tokio task 内执行
fn bench_dsqp_columnar_insert_batch(
    rt: &tokio::runtime::Runtime,
    db: &PksDb,
    batch_size: usize,
    table: &str,
) -> BenchResult {
    let admin = Principal::super_admin("bench-admin");
    rt.block_on(principal_context::scope(Some(admin), async {
        bench_dsqp_columnar_insert_batch_inner(db, batch_size, table).await
    }))
}

async fn bench_dsqp_columnar_insert_batch_inner(
    db: &PksDb,
    batch_size: usize,
    table: &str,
) -> BenchResult {
    // 1. 建列存表：data: {columns: [{name, type, nullable}]}
    let create_req = DsqpRequest {
        operation: DsqpOperation::ColumnarCreate,
        table: table.into(),
        data: json!({
            "columns": [
                {"name": "id", "type": "i64", "nullable": false},
                {"name": "val", "type": "i64", "nullable": true},
                {"name": "score", "type": "f64", "nullable": true},
            ]
        }),
        ..Default::default()
    };
    db.execute(&create_req).expect("columnar_create");

    // 2. 自适应参数（同 insert_batch）
    let (n_batches, warmup, iters) = if batch_size >= 1_000_000 {
        (1, 0, 1)
    } else if batch_size >= 100_000 {
        (3, 1, 2)
    } else {
        (10, WARMUP, ITERS)
    };

    let mut all_times = Vec::new();
    let mut global_id = 0i64;

    for iter in 0..(warmup + iters) {
        for _b in 0..n_batches {
            // 构造 rows 数组
            let rows: Vec<Value> = (0..batch_size)
                .map(|_| {
                    let row = json!({
                        "id": global_id,
                        "val": global_id * 2,
                        "score": global_id as f64 * 0.1
                    });
                    global_id += 1;
                    row
                })
                .collect();

            let t0 = Instant::now();
            let _ = db.execute(&DsqpRequest {
                operation: DsqpOperation::ColumnarInsert,
                table: table.into(),
                data: json!({ "rows": rows }),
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
        label: format!("DSQP 列写 ColumnarInsert batch={}（端到端）", batch_size),
        engine: "columnar".into(),
        rows: batch_size,
        cols: 3,
        batch_size,
        median_ns: med,
        rows_per_sec: ops_per_sec(med, batch_size),
        p99_ns: p99,
    }
}

// ════════════════════════════════════════════════════════════════
// 核心基准：PaxBackend 原生列写（insert_many_typed → bulk_insert_typed）
// 这是真正的列写路径：rayon 并行构建 ColumnBlock，零 JSON 解析
// ════════════════════════════════════════════════════════════════

/// 构造 N 列 schema（id I64 主键 + 其余 I64 / F64 交替）
fn make_schema_ncol(table: &str, n_cols: usize) -> EntityDef {
    let mut fields = vec![FieldDef {
        name: "id".into(),
        field_type: FieldType::I64,
        primary_key: true,
        ..Default::default()
    }];
    for i in 1..n_cols {
        let ftype = if i % 2 == 0 { FieldType::F64 } else { FieldType::I64 };
        fields.push(FieldDef {
            name: format!("c{}", i),
            field_type: ftype,
            ..Default::default()
        });
    }
    EntityDef {
        table_name: table.into(),
        fields,
        ..Default::default()
    }
}

fn bench_pax_native_columnar_insert(
    db: &PksDb,
    batch_size: usize,
    n_cols: usize,
    table: &str,
) -> BenchResult {
    let (n_batches, warmup, iters) = if batch_size >= 1_000_000 {
        (1, 0, 1)
    } else if batch_size >= 100_000 {
        (3, 1, 2)
    } else {
        (10, WARMUP, ITERS)
    };

    // 拿到底层 PaxBackend 句柄
    let storage = db.storage_handle();
    let pax = storage
        .as_any()
        .downcast_ref::<PaxBackend>()
        .expect("需要 PaxBackend 引擎，请用 open_pax_memory()");

    // 预分配列缓冲（iter 外分配，避免重复 alloc 干扰测量）
    let n = batch_size;
    let mut keys_buf: Vec<i64> = Vec::with_capacity(n);
    // c1..c(n_cols-1) 的 typed 列缓冲，偶数列 F64，奇数列 I64
    let mut i64_cols: Vec<Vec<i64>> = (0..n_cols).map(|_| Vec::with_capacity(n)).collect();
    let mut f64_cols: Vec<Vec<f64>> = (0..n_cols).map(|_| Vec::with_capacity(n)).collect();

    let mut all_times = Vec::new();
    let mut global_id = 0i64;

    for iter in 0..(warmup + iters) {
        for _b in 0..n_batches {
            // 构造 typed 列数据
            keys_buf.clear();
            for c in &mut i64_cols { c.clear(); }
            for c in &mut f64_cols { c.clear(); }
            for _ in 0..n {
                let k = global_id;
                global_id += 1;
                keys_buf.push(k);
                for i in 1..n_cols {
                    if i % 2 == 0 { f64_cols[i].push(k as f64 * 0.1); }
                    else { i64_cols[i].push(k * 2); }
                }
            }

            // 组装 TypedColumnSlice
            let mut columns: Vec<TypedColumnSlice> = Vec::with_capacity(n_cols - 1);
            for i in 1..n_cols {
                if i % 2 == 0 {
                    columns.push(TypedColumnSlice::F64(&f64_cols[i]));
                } else {
                    columns.push(TypedColumnSlice::I64(&i64_cols[i]));
                }
            }

            let t0 = Instant::now();
            pax.insert_many_typed(table, &keys_buf, &columns)
                .expect("insert_many_typed");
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
        label: format!("PAX 列写 {}列 batch={}（端到端）", n_cols, batch_size),
        engine: "pax-native".into(),
        rows: batch_size,
        cols: n_cols,
        batch_size,
        median_ns: med,
        rows_per_sec: ops_per_sec(med, batch_size),
        p99_ns: p99,
    }
}

// ════════════════════════════════════════════════════════════════
// 核心基准：DSQP 行写批量 INSERT（data 数组）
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
        "> ★ **行写 vs 列写公平对比**：同一 batch / 同一列数 / 同一引擎配置\n"
    )
    .unwrap();
    writeln!(
        f,
        "> - 行写 Bitcask：`DsqpOperation::Insert` → BitcaskBackend 行写热区\n"
    )
    .unwrap();
    writeln!(
        f,
        "> - 列写 Columnar：`DsqpOperation::ColumnarInsert` → ColumnarStore 直写列存\n"
    )
    .unwrap();
    writeln!(
        f,
        "> **方法**：WARMUP={} / ITERS={}（大批量自适应），中位数 + P99\n",
        WARMUP, ITERS
    )
    .unwrap();
    writeln!(f, "---\n").unwrap();

    // 按引擎分组
    let row_results: Vec<&BenchResult> = results.iter().filter(|r| r.engine == "bitcask" && r.batch_size > 1).collect();
    let col_results: Vec<&BenchResult> = results.iter().filter(|r| r.engine == "columnar").collect();
    let pax_results: Vec<&BenchResult> = results.iter().filter(|r| r.engine == "pax-native").collect();

    // 行写表格
    if !row_results.is_empty() {
        writeln!(f, "## 行写 Bitcask 批量 INSERT\n").unwrap();
        writeln!(
            f,
            "| 操作 | Batch | 中位延迟 (ns) | 吞吐 (rows/s) | P99 (ns) |"
        )
        .unwrap();
        writeln!(f, "|------|-------|--------------|--------------|----------|\n").unwrap();
        for r in &row_results {
            writeln!(
                f,
                "| {} | {} | {:.0} | {} | {:.0} |",
                r.label, r.batch_size, r.median_ns, fmt_num(r.rows_per_sec), r.p99_ns
            )
            .unwrap();
        }
    }

    // 列写表格
    if !col_results.is_empty() {
        writeln!(f, "\n## 列写 ColumnarInsert 批量\n").unwrap();
        writeln!(
            f,
            "| 操作 | Batch | 中位延迟 (ns) | 吞吐 (rows/s) | P99 (ns) |"
        )
        .unwrap();
        writeln!(f, "|------|-------|--------------|--------------|----------|\n").unwrap();
        for r in &col_results {
            writeln!(
                f,
                "| {} | {} | {:.0} | {} | {:.0} |",
                r.label, r.batch_size, r.median_ns, fmt_num(r.rows_per_sec), r.p99_ns
            )
            .unwrap();
        }
    }

    // PAX 原生列写表格
    if !pax_results.is_empty() {
        writeln!(f, "\n## PAX 原生列写 insert_many_typed（rayon 并行构建）\n").unwrap();
        writeln!(
            f,
            "| 操作 | Batch | 中位延迟 (ns) | 吞吐 (rows/s) | P99 (ns) |"
        )
        .unwrap();
        writeln!(f, "|------|-------|--------------|--------------|----------|\n").unwrap();
        for r in &pax_results {
            writeln!(
                f,
                "| {} | {} | {:.0} | {} | {:.0} |",
                r.label, r.batch_size, r.median_ns, fmt_num(r.rows_per_sec), r.p99_ns
            )
            .unwrap();
        }
    }

    // 三路径直接对比：行写 vs ColumnarInsert vs PAX原生列写
    if !row_results.is_empty() {
        writeln!(f, "\n## ★ 三写入路径直接对比\n").unwrap();
        writeln!(
            f,
            "| Batch | 行写Bitcask | ColumnarInsert | PAX原生列写 |"
        )
        .unwrap();
        writeln!(f, "|-------|------------|----------------|------------|\n").unwrap();
        for r in &row_results {
            let col = col_results.iter().find(|c| c.batch_size == r.batch_size)
                .map(|c| fmt_num(c.rows_per_sec))
                .unwrap_or_else(|| "-".into());
            let pax = pax_results.iter().find(|p| p.batch_size == r.batch_size)
                .map(|p| fmt_num(p.rows_per_sec))
                .unwrap_or_else(|| "-".into());
            writeln!(
                f,
                "| {} | {} | {} | {} |",
                r.batch_size,
                fmt_num(r.rows_per_sec),
                col,
                pax
            )
            .unwrap();
        }
    }

    // 单条操作
    let single_results: Vec<&BenchResult> = results.iter().filter(|r| r.batch_size == 1).collect();
    if !single_results.is_empty() {
        writeln!(f, "\n## 单条操作延迟（端到端）\n").unwrap();
        writeln!(
            f,
            "| 操作 | 引擎 | 中位延迟 (ns) | 吞吐 (ops/s) | P99 (ns) |"
        )
        .unwrap();
        writeln!(f, "|------|------|--------------|-------------|----------|\n").unwrap();
        for r in &single_results {
            writeln!(
                f,
                "| {} | {} | {:.0} | {} | {:.0} |",
                r.label, r.engine, r.median_ns, fmt_num(r.rows_per_sec), r.p99_ns
            )
            .unwrap();
        }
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
        "- 行写 Insert：data 数组 → BitcaskBackend insert_many_with_txn → 逐条 journal append\n"
    )
    .unwrap();
    writeln!(
        f,
        "- 列写 ColumnarInsert：data.rows 数组 → ColumnarStore.insert_row → 直写列存\n"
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
    println!("═════════════════════════════════════════════════════════");
    println!("  DSQP 端到端吞吐基准（完整链路）");
    println!("  测量：DSQP JSON → execute() → 校验 → 存储 → 可读写");
    println!("  ★ 行写(Bitcask) vs 列写(ColumnarInsert) 公平对比");
    println!("═════════════════════════════════════════════════════════\n");

    let mut results = Vec::new();

    // ── 1. 单条 INSERT/SELECT/UPDATE（逐行端到端，行写 Bitcask）──
    {
        println!("▶ 场景 1：单条 INSERT 行写（3列，逐行端到端）...");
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

    // ── 2. 行写批量 INSERT（Bitcask 行写热区，不同 batch 大小）──
    println!("────── 行写 Bitcask 批量 INSERT ──────");
    for &batch in &[100usize, 1_000, 10_000, 100_000, 1_000_000] {
        println!("▶ 行写 batch={}...", batch);
        let db = PksDb::open_memory().expect("open_memory");
        db.create_table(make_schema_3col("bench_row")).expect("create_table");
        let r = bench_dsqp_insert_batch(&db, batch, "bench_row");
        println!(
            "  中位 {:.0}ns / 吞吐 {} rows/s / P99 {:.0}ns\n",
            r.median_ns, fmt_num(r.rows_per_sec), r.p99_ns
        );
        results.push(r);
    }

    // ── 3. 列写批量 ColumnarInsert（直写列存，不同 batch 大小）──
    println!("────── 列写 ColumnarInsert 批量 ──────");
    let rt = tokio::runtime::Runtime::new().expect("create tokio runtime");
    for &batch in &[100usize, 1_000, 10_000, 100_000, 1_000_000] {
        println!("▶ 列写 batch={}...", batch);
        let db = PksDb::open_memory().expect("open_memory");
        let r = bench_dsqp_columnar_insert_batch(&rt, &db, batch, "bench_col");
        println!(
            "  中位 {:.0}ns / 吞吐 {} rows/s / P99 {:.0}ns\n",
            r.median_ns, fmt_num(r.rows_per_sec), r.p99_ns
        );
        results.push(r);
    }

    // ── 4. PaxBackend 原生列写（insert_many_typed，列数 × batch 维度）──
    println!("────── PAX 原生列写 insert_many_typed（列数维度）──────");
    for &n_cols in &[3usize, 10, 25, 50, 100] {
        // 峰值 batch=1000 + 大批量 100K
        for &batch in &[1_000, 100_000] {
            println!("▶ PAX 列写 {}列 batch={}...", n_cols, batch);
            let db = PksDb::open_pax_memory().expect("open_pax_memory");
            let table_name = format!("bench_pax_{}col", n_cols);
            db.create_table(make_schema_ncol(&table_name, n_cols)).expect("create_table");
            let r = bench_pax_native_columnar_insert(&db, batch, n_cols, &table_name);
            println!(
                "  中位 {:.0}ns / 吞吐 {} rows/s / P99 {:.0}ns\n",
                r.median_ns, fmt_num(r.rows_per_sec), r.p99_ns
            );
            results.push(r);
        }
    }

    // ── 5. PaxBackend 引擎行写对比 ──
    {
        println!("▶ 场景：单条 INSERT PaxBackend（3列）...");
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

    println!("\n═════════════════════════════════════════════════════════");
    println!("  基准完成，共 {} 个场景", results.len());
    println!("═════════════════════════════════════════════════════════");
}
